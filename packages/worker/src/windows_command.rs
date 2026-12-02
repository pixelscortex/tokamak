//! Windows command resolution and quoting, tested without requiring Windows.
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

pub(super) fn merge_paths(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    paths
        .into_iter()
        .filter(|path| {
            let key = path
                .to_string_lossy()
                .trim_end_matches(['/', '\\'])
                .replace('/', "\\")
                .to_uppercase();
            seen.insert(key)
        })
        .collect()
}

pub(super) fn find_program(
    name: &Path,
    search: impl IntoIterator<Item = PathBuf>,
    pathext: Option<&str>,
    mut is_file: impl FnMut(&Path) -> bool,
) -> Option<PathBuf> {
    if name.extension().is_some() {
        return search
            .into_iter()
            .map(|dir| dir.join(name))
            .find(|path| is_file(path));
    }
    let extensions: Vec<_> = std::iter::once("EXE")
        .chain(
            pathext
                .unwrap_or(".COM;.EXE;.BAT;.CMD")
                .split(';')
                .filter_map(|ext| {
                    let ext = ext.trim().strip_prefix('.')?;
                    // Only what CreateProcess or cmd.exe can start. A default
                    // PATHEXT also lists script types (.JS, .VBS, .PY) that
                    // would shadow a real shim later on PATH and then fail.
                    ["com", "bat", "cmd"]
                        .iter()
                        .any(|known| ext.eq_ignore_ascii_case(known))
                        .then_some(ext)
                }),
        )
        .collect();
    for dir in search {
        let path = dir.join(name);
        for ext in &extensions {
            let candidate = path.with_extension(ext);
            if is_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}

/// Whether Windows will run this file through `cmd.exe`. Windows ignores
/// trailing dots and spaces in a file name, so `tool.cmd.` is still a batch
/// file (CVE-2024-43402) and must take the escaped `cmd.exe` path.
pub(super) fn is_batch(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy();
    let name = name.trim_end_matches(['.', ' ']);
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum NpmShim<'a> {
    Exe(&'a str),
    Node(&'a str),
}

pub(super) fn npm_shim(batch: &str) -> Option<NpmShim<'_>> {
    // Match cmd-shim's complete template. An arbitrary batch script may finish
    // by forwarding %*, but skipping the preceding commands changes its behavior.
    let mut lines = batch
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    for line in [
        "@ECHO off",
        "GOTO start",
        ":find_dp0",
        "SET dp0=%~dp0",
        "EXIT /b",
        ":start",
        "SETLOCAL",
        "CALL :find_dp0",
    ] {
        if !lines.next()?.eq_ignore_ascii_case(line) {
            return None;
        }
    }
    let next = lines.next()?;
    let shim = if next.eq_ignore_ascii_case(r#"IF EXIST "%dp0%\node.exe" ("#) {
        for line in [
            r#"SET "_prog=%dp0%\node.exe""#,
            ") ELSE (",
            r#"SET "_prog=node""#,
            ")",
        ] {
            if !lines.next()?.eq_ignore_ascii_case(line) {
                return None;
            }
        }
        let tail = lines.next()?;
        let command =
            tail.strip_prefix("endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & ")?;
        let command = command
            .strip_prefix("set PATHEXT=%PATHEXT:;.JS;=;% & ")
            .unwrap_or(command);
        NpmShim::Node(shim_target(
            command.strip_prefix(r#""%_prog%""#)?.trim_start(),
        )?)
    } else {
        let target = shim_target(next)?;
        if !target.rsplit_once('.')?.1.eq_ignore_ascii_case("exe") {
            return None;
        }
        NpmShim::Exe(target)
    };
    lines.next().is_none().then_some(shim)
}

fn shim_target(command: &str) -> Option<&str> {
    let (quoted, args) = command.strip_prefix('"')?.split_once('"')?;
    if !args.starts_with(char::is_whitespace) || args.trim_start() != "%*" {
        return None;
    }
    let relative = quoted
        .strip_prefix("%dp0%")
        .or_else(|| quoted.strip_prefix("%~dp0"))?
        .trim_start_matches(['\\', '/']);
    (!relative.is_empty()
        && !relative.starts_with('-')
        && !relative.contains(['%', '!', ':', '*', '?', '<', '>', '|'])
        && !relative.chars().any(char::is_control))
    .then_some(relative)
}

pub(super) fn batch_command_line(script: &str, args: &[String]) -> Option<String> {
    if script.contains('"') || script.ends_with('\\') {
        return None;
    }
    // Like Rust's Windows batch launcher: force extensions on, disable AutoRun
    // and delayed expansion, and supply one extra quote pair for cmd to strip.
    let mut command = String::from("cmd.exe /e:on /v:off /d /s /c \"");
    append_batch_arg(&mut command, script)?;
    for arg in args {
        command.push(' ');
        append_batch_arg(&mut command, arg)?;
    }
    command.push('"');
    // cmd.exe accepts at most 8,191 characters, even though CreateProcess
    // accepts longer command lines. Never let it truncate an escaped argument.
    (command.encode_utf16().count() <= 8191).then_some(command)
}

fn append_batch_arg(command: &mut String, arg: &str) -> Option<()> {
    if arg.chars().any(|ch| ch.is_control() && ch != '\t') {
        return None;
    }
    command.push('"');
    let mut slashes = 0;
    for ch in arg.chars() {
        match ch {
            '\\' => slashes += 1,
            '"' => {
                for _ in 0..slashes {
                    command.push('\\');
                }
                command.push('"');
                slashes = 0;
            }
            '%' => {
                // A zero-length expansion breaks up %VAR% so that the
                // original percent sign reaches the batch file literally.
                command.push_str("%%cd:~,");
                slashes = 0;
            }
            _ => slashes = 0,
        }
        command.push(ch);
    }
    for _ in 0..slashes {
        command.push('\\');
    }
    command.push('"');
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_batch_name_with_trailing_dots_or_spaces_is_still_a_batch_file() {
        for name in [
            "tool.cmd",
            "TOOL.BAT",
            "tool.cmd.",
            "tool.bat ",
            "tool.cmd. .",
        ] {
            assert!(is_batch(Path::new(name)), "{name}");
        }
        for name in ["tool.exe", "tool", "cmd", "tool.cmd.exe"] {
            assert!(!is_batch(Path::new(name)), "{name}");
        }
    }

    #[test]
    fn script_types_in_pathext_do_not_shadow_a_shim() {
        let found = find_program(
            Path::new("codex"),
            [PathBuf::from("a"), PathBuf::from("b")],
            Some(".COM;.EXE;.BAT;.CMD;.JS;.PY"),
            |path| {
                path == Path::new("a").join("codex.JS") || path == Path::new("b").join("codex.CMD")
            },
        );
        assert_eq!(found, Some(Path::new("b").join("codex.CMD")));
    }

    const HEAD: &str = "@ECHO off\r\nGOTO start\r\n:find_dp0\r\nSET dp0=%~dp0\r\nEXIT /b\r\n:start\r\nSETLOCAL\r\nCALL :find_dp0\r\n";
    const NODE: &str = concat!(
        r#"IF EXIST "%dp0%\node.exe" ("#,
        "\r\n",
        r#"  SET "_prog=%dp0%\node.exe""#,
        "\r\n",
        ") ELSE (\r\n",
        r#"  SET "_prog=node""#,
        "\r\n",
        ")\r\n\r\n",
        r#"endLocal & goto #_undefined_# 2>NUL || title %COMSPEC% & set PATHEXT=%PATHEXT:;.JS;=;% & "%_prog%"  "%dp0%\node_modules\@openai\codex\bin\codex.js" %*"#,
        "\r\n",
    );

    #[test]
    fn path_order_wins_before_extension_order() {
        let [first, second] = ["first", "second"].map(PathBuf::from);
        let shim = first.join("codex.CMD");
        let later_exe = second.join("codex.EXE");
        let paths = || [first.clone(), second.clone()];
        let bare = Path::new("codex");
        assert_eq!(
            find_program(bare, paths(), None, |path| path == shim
                || path == later_exe),
            Some(shim.clone())
        );
        let exe = first.join("codex.EXE");
        assert_eq!(
            find_program(bare, paths(), Some(".CMD;.EXE"), |path| path == shim
                || path == exe),
            Some(exe)
        );
        assert_eq!(
            find_program(Path::new("codex.CMD"), paths(), Some(".EXE"), |path| path
                == shim),
            Some(shim)
        );
        let bat = first.join("codex.BAT");
        assert_eq!(
            find_program(bare, paths(), Some(".CMD;.BAT"), |path| path
                == first.join("codex.CMD")
                || path == bat),
            Some(first.join("codex.CMD"))
        );
    }

    #[test]
    fn paths_keep_the_first_spelling_and_order() {
        let paths = [
            r"C:\Git\cmd",
            r"c:/git/CMD/",
            r"C:\Windows",
            r"c:\WINDOWS",
            r"D:\New",
        ]
        .map(PathBuf::from);
        assert_eq!(
            merge_paths(paths),
            [r"C:\Git\cmd", r"C:\Windows", r"D:\New"].map(PathBuf::from)
        );
    }

    #[test]
    fn recognizes_node_and_native_npm_shims() {
        assert_eq!(
            npm_shim(&format!("{HEAD}{NODE}")),
            Some(NpmShim::Node(r"node_modules\@openai\codex\bin\codex.js")),
        );
        assert_eq!(
            npm_shim(&format!(
                r#"{HEAD}"%~dp0node_modules\package\bin\agent.exe" %*"#
            )),
            Some(NpmShim::Exe(r"node_modules\package\bin\agent.exe")),
        );
    }

    #[test]
    fn leaves_custom_batch_files_to_cmd() {
        let wrapper = r#""%dp0%\agent.exe" %*"#;
        assert_eq!(npm_shim(wrapper), None);
        assert_eq!(npm_shim(&format!("{HEAD}SET CUSTOM=1\r\n{wrapper}")), None);
        assert_eq!(npm_shim(&format!("{HEAD}{wrapper} & echo done")), None);
        assert_eq!(npm_shim(&format!("{HEAD}{NODE}echo done")), None);
    }

    #[test]
    fn quotes_cmd_metacharacters_without_expansion() {
        let args = ["", "space \"quote\" & %PATH% ^ !", r"path with spaces\"].map(String::from);
        assert_eq!(
            batch_command_line(r"C:\with %TEST%\x.cmd", &args).as_deref(),
            Some(
                r#"cmd.exe /e:on /v:off /d /s /c ""C:\with %%cd:~,%TEST%%cd:~,%\x.cmd" "" "space ""quote"" & %%cd:~,%PATH%%cd:~,% ^ !" "path with spaces\\"""#
            ),
        );
    }

    #[test]
    fn rejects_arguments_cmd_cannot_safely_pass() {
        for arg in ["\r", "\n", "\0", &"x".repeat(8192)] {
            assert!(batch_command_line(r"C:\x.cmd", &[arg.into()]).is_none());
        }
    }
}
