use std::{path::Path, rc::Rc};

use anyhow::Context;

use rquickjs::{
    Ctx, Exception, Module, Result,
    loader::{ImportAttributes, Loader, Resolver},
    module::Declared,
};

use crate::{
    builtins::{action_builtin, load_builtin},
    fs::NativeFs,
};

#[derive(Clone)]
pub struct Bundle(Rc<str>);

impl Bundle {
    pub fn new(code: &Path) -> anyhow::Result<Self> {
        let code = code
            .canonicalize()
            .context("Resolving caller action bundle")?;
        let root = code
            .to_str()
            .context("Caller action bundle path is not UTF-8")?;
        Ok(Self(Rc::from(root)))
    }

    pub fn root(&self) -> &str {
        &self.0
    }

    fn path(&self, name: &str) -> Option<&Path> {
        (name == self.root()).then_some(Path::new(self.root()))
    }
}

pub struct Resolve(pub Bundle);

impl Resolver for Resolve {
    fn resolve<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        base: &str,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> Result<String> {
        let name = match name {
            "path" => "node:path",
            "os" => "node:os",
            "crypto" => "node:crypto",
            "url" => "node:url",
            "fs/promises" => "node:fs/promises",
            _ => name,
        };
        #[cfg(windows)]
        if base == "node:url" && matches!(name, "tokamaq:url" | "tokamaq:file-url") {
            return Ok(name.to_owned());
        }
        if matches!(
            name,
            "node:path" | "node:fs/promises" | "node:os" | "node:crypto" | "node:url"
        ) || (base == "tokamaq:entry" && self.0.path(name).is_some())
            || (base == "node:fs/promises" && name == "tokamaq:fs")
            || (base == "node:path" && name == "tokamaq:path")
        {
            Ok(name.to_owned())
        } else {
            Err(Exception::throw_reference(
                ctx,
                &format!("Module is not allowed on the plugin host: {name} (imported from {base})"),
            ))
        }
    }
}

pub struct Load(pub Bundle);

impl Loader for Load {
    fn load<'js>(
        &mut self,
        ctx: &Ctx<'js>,
        name: &str,
        _: Option<ImportAttributes<'js>>,
    ) -> Result<Module<'js, Declared>> {
        let ctx = ctx.clone();
        match name {
            #[cfg(windows)]
            "node:url" => Module::declare(ctx, name, include_str!("url.windows.js")),
            #[cfg(windows)]
            "tokamaq:url" => Module::declare_def::<llrt_url::UrlModule, _>(ctx, name),
            #[cfg(windows)]
            "tokamaq:file-url" => Module::declare_def::<FileUrl, _>(ctx, name),
            name if name == "tokamaq:path" || action_builtin(name).is_some() => {
                load_builtin(ctx, name)
            }
            "node:fs/promises" => Module::declare(ctx, name, include_str!("fs.js")),
            "tokamaq:fs" => Module::declare_def::<NativeFs, _>(ctx, name),
            _ => {
                let path = self
                    .0
                    .path(name)
                    .ok_or_else(|| rquickjs::Error::new_loading(name))?;
                Module::declare(ctx, name, std::fs::read(path)?)
            }
        }
    }
}

#[cfg(windows)]
struct FileUrl;

#[cfg(windows)]
impl rquickjs::module::ModuleDef for FileUrl {
    fn declare(exports: &rquickjs::module::Declarations) -> Result<()> {
        exports.declare("fileURLToPath")?;
        Ok(())
    }

    fn evaluate<'js>(_: &Ctx<'js>, exports: &rquickjs::module::Exports<'js>) -> Result<()> {
        use rquickjs::{Coerced, prelude::Func};

        exports.export(
            "fileURLToPath",
            Func::from(|ctx: Ctx<'js>, Coerced(value): Coerced<String>| {
                let invalid = || Exception::throw_type(&ctx, "Expected a valid Windows file URL");
                let url = url::Url::parse(&value).map_err(|_| invalid())?;
                if url.scheme() != "file"
                    || url.path().as_bytes().windows(3).any(|sequence| {
                        sequence.eq_ignore_ascii_case(b"%2f")
                            || sequence.eq_ignore_ascii_case(b"%5c")
                    })
                {
                    return Err(invalid());
                }
                let path = url.to_file_path().map_err(|_| invalid())?;
                path.into_os_string().into_string().map_err(|_| invalid())
            }),
        )?;
        Ok(())
    }
}
