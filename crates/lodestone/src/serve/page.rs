//! The page's own files, built into the program.
use super::http::Reply;

macro_rules! files {
    ($($name:literal: $kind:literal,)*) => {
        &[$((
            concat!("/", $name),
            $kind,
            include_bytes!(concat!("../../web/", $name)) as &[u8],
        )),*]
    };
}

type File = (&'static str, &'static str, &'static [u8]);

const FILES: &[File] = files! {
    "index.html": "text/html; charset=utf-8",
    "app.css": "text/css",
    "app.js": "text/javascript",
    "icons.js": "text/javascript",
    "pose3d.js": "text/javascript",
    "vendor/camera-controls.module.min.js": "text/javascript",
    "vendor/camera-controls.LICENSE": "text/plain",
    "vendor/three.module.min.js": "text/javascript",
    "vendor/three.LICENSE": "text/plain",
    "fonts/inter.LICENSE": "text/plain",
    "fonts/jetbrains-mono.LICENSE": "text/plain",
    "fonts/space-grotesk.LICENSE": "text/plain",
    "fonts/inter-400.woff2": "font/woff2",
    "fonts/inter-500.woff2": "font/woff2",
    "fonts/inter-600.woff2": "font/woff2",
    "fonts/jbmono-400.woff2": "font/woff2",
    "fonts/jbmono-500.woff2": "font/woff2",
    "fonts/jbmono-600.woff2": "font/woff2",
    "fonts/sg-500.woff2": "font/woff2",
    "fonts/sg-600.woff2": "font/woff2",
};

pub fn file(path: &str) -> Option<Reply> {
    let path = if path == "/" { "/index.html" } else { path };
    if path == "/licenses.txt" {
        return Some(Reply::bytes(
            "text/plain; charset=utf-8",
            crate::LICENSES.as_bytes(),
        ));
    }
    let (_, kind, bytes) = FILES.iter().find(|(name, _, _)| *name == path)?;
    // Always asked for again, so that an update shows at once
    Some(Reply::bytes(kind, *bytes).header("Cache-Control", "no-cache"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// A file added to the folder but not to the list would be missing from the page.
    #[test]
    fn every_file_is_listed() {
        fn look(dir: &Path, root: &Path, missing: &mut Vec<String>) {
            for f in std::fs::read_dir(dir).unwrap() {
                let path = f.unwrap().path();
                let name = format!("/{}", path.strip_prefix(root).unwrap().display());
                if path.is_dir() && name != "/src" {
                    look(&path, root, missing);
                } else if path.is_file() && file(&name).is_none() {
                    missing.push(name);
                }
            }
        }
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("web");
        let mut missing = Vec::new();
        look(&root, &root, &mut missing);
        assert!(missing.is_empty(), "{missing:?}");
        assert!(file("/licenses.txt").is_some());
        assert!(file("/").is_some() && file("/src").is_none() && file("/../Cargo.toml").is_none());
    }
}
