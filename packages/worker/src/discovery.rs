use std::path::PathBuf;

#[cfg(not(windows))]
pub fn search_paths() -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    // Static locations keep listing cheap, including when Finder omitted the
    // shell PATH. Never launch npm (or a downloading npx/bunx) during discovery.
    let directories = [
        "~/.local/bin",
        "~/.npm-global/bin",
        "~/.bun/bin",
        "~/.local/share/vite-plus/bin",
        "/opt/homebrew/bin",
        "/usr/local/bin",
        "~/.volta/bin",
    ];
    for directory in directories {
        if let Some(relative) = directory.strip_prefix("~/") {
            if let Some(home) = &home {
                paths.push(home.join(relative));
            }
        } else {
            paths.push(directory.into());
        }
    }
    paths
}

#[cfg(windows)]
pub(super) fn search_paths() -> Vec<PathBuf> {
    use std::{env, path::Path};
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let inherited = env::var_os("PATH");
    let machine = registry_path(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
    );
    let user = registry_path(HKEY_CURRENT_USER, "Environment");
    let npm = env::var_os("APPDATA").map(|dir| PathBuf::from(dir).join("npm"));
    let home = directories::BaseDirs::new();
    let fallbacks = home
        .as_ref()
        .into_iter()
        .flat_map(|dirs| [".local/bin", ".bun/bin"].map(|dir| dirs.home_dir().join(dir)));
    super::windows_command::merge_paths(
        [&inherited, &machine, &user]
            .into_iter()
            .flatten()
            .flat_map(env::split_paths)
            .chain(npm)
            .chain(fallbacks)
            .filter(|dir| Path::is_absolute(dir))
            .filter(|dir| !dir.to_string_lossy().contains('"')),
    )
}

#[cfg(windows)]
fn registry_path(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
) -> Option<std::ffi::OsString> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt, ptr::null_mut};
    use windows_sys::Win32::{
        Foundation::ERROR_SUCCESS,
        System::Registry::{RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW},
    };

    let key: Vec<_> = subkey.encode_utf16().chain([0]).collect();
    let name = windows_sys::w!("Path");
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let mut bytes = 0;
    // SAFETY: NUL-terminated key and value names; a null output queries the
    // size. RegGetValueW expands REG_EXPAND_SZ in the current environment.
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name,
            flags,
            null_mut(),
            null_mut(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS || bytes == 0 {
        return None;
    }
    let mut value = vec![0u16; (bytes as usize).div_ceil(size_of::<u16>())];
    // SAFETY: The buffer has at least `bytes` writable bytes. If the value
    // grows between reads, Windows reports the size change without overrunning it.
    let status = unsafe {
        RegGetValueW(
            root,
            key.as_ptr(),
            name,
            flags,
            null_mut(),
            value.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    Some(OsString::from_wide(value.split(|&unit| unit == 0).next()?))
}
