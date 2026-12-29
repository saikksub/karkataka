//! npm packages in scenes: `import * as THREE from "three"` works when the package is installed in
//! the project folder (`npm install three`, or pnpm or yarn: anything that fills `node_modules`).
//!
//! karka reads the packages itself, no Node and no bundler:
//! - It follows the scenes' imports (see `reachable`) and resolves each bare name the way Node
//!   does: the nearest `node_modules/<name>` going up from the importing file, then the package's
//!   `exports` (conditions browser, import, module, production, default), or `module`, `browser`,
//!   `main`.
//! - It reads the package's ES modules and every file they import, and rewrites those imports to
//!   keys the page's import map knows (`@npm/<name>@<version>/<file>`). The same file is one module
//!   whoever imports it, so a package keeps one copy of its state.
//! - The page gets the result as `modules` (key → source) and `aliases` (what a scene writes → key).
//!
//! Only ES modules work. A package that ships CommonJS only is refused with a message saying so.

use regex::{Captures, Regex};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

/// What the page needs for the npm packages a project's scenes import.
#[derive(Debug, Default)]
pub struct Packages {
    /// Module key (`@npm/three@0.170.0/build/three.module.js`) → ES module source.
    pub modules: BTreeMap<String, String>,
    /// A name a scene imports (`three`, `three/addons/controls/OrbitControls.js`) → module key.
    pub aliases: BTreeMap<String, String>,
}

/// Modules karka provides itself; scenes import these as they are.
const BUILT_IN: [&str; 5] = ["solid-js", "solid-js/web", "solid-js/store", "@karkataka/runtime", "@karkataka/player"];
/// Extensions of the project's code files (see packages/compiler: CODE).
const PROJECT_CODE: [&str; 5] = ["tsx", "ts", "jsx", "js", "json"];
/// What a package's `exports` may choose, in the order the package lists them.
const CONDITIONS: [&str; 5] = ["browser", "import", "module", "production", "default"];
/// Modules Node has and a page does not.
const NODE_BUILT_INS: [&str; 24] = [
    "assert", "buffer", "child_process", "cluster", "crypto", "dgram", "dns", "events", "fs", "http", "https", "net", "os", "path", "perf_hooks", "process", "querystring", "readline", "stream", "string_decoder", "tls", "url", "util", "zlib",
];

/// `from "x"`, `import "x"`, `import("x")`: the prefix, the quote, the name, the closing quote.
fn imports_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(\bfrom\s*|\bimport\s*\(?\s*)(["'])([^"'\n\r]+)(["'])"#).expect("a valid pattern"))
}

/// Does this look like ES module code (and not CommonJS)?
fn is_es_module(source: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r#"\bexport\s*(?:\{|\*|default\b|const\b|let\b|var\b|function\b|class\b|async\b)|\bimport\s*(?:[\w$*{"']|\()"#).expect("a valid pattern"));
    re.is_match(source)
}

/// Every name the source imports (`./a`, `three`, ...).
fn specifiers(source: &str) -> Vec<String> {
    imports_re().captures_iter(source).map(|c| c[3].to_string()).collect()
}

/// The source with each import name replaced by `f(name)` (when it gives one).
fn rewrite(source: &str, mut f: impl FnMut(&str) -> Option<String>) -> String {
    imports_re()
        .replace_all(source, |c: &Captures| match f(&c[3]) {
            Some(new) => format!("{}{}{}{}", &c[1], &c[2], new, &c[4]),
            None => c[0].to_string(),
        })
        .into_owned()
}

fn is_relative(spec: &str) -> bool {
    spec.starts_with("./") || spec.starts_with("../")
}

/// Is `spec` the name of a package (`three`, `@scope/pkg/sub`)?
fn is_package_name(spec: &str) -> bool {
    let name = spec.strip_prefix("node:").map_or(spec, |_| "");
    !name.is_empty() && !is_relative(name) && !name.starts_with(['/', '#', '.']) && !name.contains("://") && !name.starts_with("data:") && !BUILT_IN.contains(&name) && !NODE_BUILT_INS.contains(&name.split('/').next().unwrap_or(""))
}

/// The package name and the rest of `spec` (`.` or `./sub/path`).
fn split_name(spec: &str) -> (String, String) {
    let mut parts = spec.splitn(if spec.starts_with('@') { 3 } else { 2 }, '/');
    let name = if spec.starts_with('@') { format!("{}/{}", parts.next().unwrap_or(""), parts.next().unwrap_or("")) } else { parts.next().unwrap_or("").to_string() };
    let rest = parts.next().map_or(".".to_string(), |r| format!("./{r}"));
    (name, rest)
}

/// `path` with `.` and `..` worked out, without touching the disk.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The file `base` names: itself, or with an extension, or its index file.
fn resolve_file(base: &Path) -> Option<PathBuf> {
    let with = |ext: &str| PathBuf::from(format!("{}{ext}", base.display()));
    let mut candidates = vec![base.to_path_buf()];
    candidates.extend([".js", ".mjs", ".json"].iter().map(|e| with(e)));
    candidates.extend(["index.js", "index.mjs"].iter().map(|i| base.join(i)));
    candidates.into_iter().find(|c| c.is_file()).and_then(|c| c.canonicalize().ok())
}

fn read_json(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// A package's file for the `exports` target `target` (a string, a list, or conditions), with
/// `star` filling in a `*`.
fn export_target(target: &Value, star: Option<&str>) -> Option<String> {
    match target {
        Value::String(s) => Some(match star {
            Some(star) => s.replace('*', star),
            None => s.clone(),
        }),
        Value::Array(list) => list.iter().find_map(|t| export_target(t, star)),
        Value::Object(conditions) => conditions.iter().filter(|(k, _)| CONDITIONS.contains(&k.as_str())).find_map(|(_, t)| export_target(t, star)),
        _ => None,
    }
}

/// The file the package's `exports` gives for `subpath` (`.` or `./sub`).
fn from_exports(exports: &Value, subpath: &str) -> Option<String> {
    let map = match exports {
        Value::Object(map) if map.keys().all(|k| k.starts_with('.')) => map.clone(),
        other => Map::from_iter([(".".to_string(), other.clone())]),
    };
    if let Some(target) = map.get(subpath) {
        return export_target(target, None);
    }
    // "./addons/*": "./examples/jsm/*": the longest pattern that fits.
    map.iter()
        .filter_map(|(key, target)| {
            let (head, tail) = key.split_once('*')?;
            let star = subpath.strip_prefix(head)?.strip_suffix(tail)?;
            Some((head.len(), export_target(target, Some(star))?))
        })
        .max_by_key(|(len, _)| *len)
        .map(|(_, file)| file)
}

/// The file `spec` (`three`, `@scope/pkg/sub`) is, for a file in `from_dir`.
fn resolve_package(spec: &str, from_dir: &Path) -> Result<PathBuf, String> {
    let (name, subpath) = split_name(spec);
    let root = from_dir
        .ancestors()
        .map(|dir| dir.join("node_modules").join(&name))
        .find(|candidate| candidate.join("package.json").is_file())
        .ok_or_else(|| format!("package \"{name}\" is not installed (no node_modules/{name} in {} or above)", from_dir.display()))?;
    let root = root.canonicalize().map_err(|e| format!("cannot read {}: {e}", root.display()))?;
    let package = read_json(&root.join("package.json")).ok_or_else(|| format!("{}/package.json is not valid JSON", root.display()))?;
    let target = if let Some(exports) = package.get("exports") {
        let file = from_exports(exports, &subpath).ok_or_else(|| format!("package \"{name}\" does not export \"{subpath}\" (or only for Node)"))?;
        root.join(file)
    } else if subpath != "." {
        root.join(&subpath)
    } else {
        let field = |key: &str| package.get(key).and_then(Value::as_str).map(str::to_string);
        root.join(field("module").or_else(|| field("browser")).or_else(|| field("main")).unwrap_or_else(|| "index.js".to_string()))
    };
    resolve_file(&normalize(&target)).ok_or_else(|| format!("package \"{name}\": no file {}", target.display()))
}

/// The package a file belongs to: its name, version and folder.
fn package_of(file: &Path) -> Option<(String, String, PathBuf)> {
    file.ancestors().skip(1).find_map(|dir| {
        let package = read_json(&dir.join("package.json"))?;
        let name = package.get("name")?.as_str()?.to_string();
        Some((name, package.get("version").and_then(Value::as_str).unwrap_or("0.0.0").to_string(), dir.to_path_buf()))
    })
}

/// The import-map key of a package file: `@npm/<name>@<version>/<path inside the package>`.
fn key_of(file: &Path) -> String {
    match package_of(file) {
        Some((name, version, root)) => format!("@npm/{name}@{version}/{}", file.strip_prefix(&root).unwrap_or(file).components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")),
        None => format!("@npm/_{}", file.display()),
    }
}

/// The project's own files the scene files (`entries`) lead to, themselves included, and the names
/// they import that are not built in. `sources` are the project's code files by path.
pub(crate) fn reachable(sources: &Map<String, Value>, entries: &[String]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut seen = BTreeSet::new();
    let mut queue: Vec<String> = entries.to_vec();
    let mut names = BTreeSet::new();
    while let Some(path) = queue.pop() {
        if !seen.insert(path.clone()) || path.ends_with(".json") {
            continue;
        }
        let Some(source) = sources.get(&path).and_then(Value::as_str) else { continue };
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        for spec in specifiers(source) {
            if is_relative(&spec) {
                let joined = normalize(&Path::new(dir).join(&spec)).to_string_lossy().replace('\\', "/");
                let candidates = std::iter::once(joined.clone()).chain(PROJECT_CODE.iter().map(|e| format!("{joined}.{e}"))).chain(PROJECT_CODE.iter().map(|e| format!("{joined}/index.{e}")));
                if let Some(found) = candidates.into_iter().find(|c| sources.contains_key(c)) {
                    queue.push(found);
                }
            } else if is_package_name(&spec) {
                names.insert(spec);
            }
        }
    }
    (seen, names)
}

/// The npm packages the project's scenes import (`entries`: the scene files, as paths in
/// `sources`), with every module they need. Names that are not installed are left out: the
/// compiler explains how to install them when the scene imports one.
pub fn bundle(dir: &Path, sources: &Map<String, Value>, entries: &[String]) -> Result<Packages, String> {
    let mut packages = Packages::default();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    let mut queued = BTreeSet::new();
    let mut enqueue = |file: PathBuf, queue: &mut VecDeque<PathBuf>| -> String {
        let key = key_of(&file);
        if queued.insert(file.clone()) {
            queue.push_back(file);
        }
        key
    };
    for name in reachable(sources, entries).1 {
        if let Ok(file) = resolve_package(&name, dir) {
            let key = enqueue(file, &mut queue);
            packages.aliases.insert(name, key);
        }
    }
    while let Some(file) = queue.pop_front() {
        let key = key_of(&file);
        let text = std::fs::read_to_string(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
        if file.extension().is_some_and(|e| e == "json") {
            let value: Value = serde_json::from_str(&text).map_err(|e| format!("{}: not valid JSON: {e}", file.display()))?;
            packages.modules.insert(key, format!("export default {value};"));
            continue;
        }
        if !is_es_module(&text) && (text.contains("module.exports") || text.contains("require(") || text.contains("exports.")) {
            let name = package_of(&file).map_or_else(|| file.display().to_string(), |(name, _, _)| name);
            return Err(format!("{name} is not an ES module package ({} uses require / module.exports). karka loads ES modules only: look for an ESM build or another package.", file.display()));
        }
        let from_dir = file.parent().unwrap_or(Path::new("")).to_path_buf();
        let rewritten = rewrite(&text, |spec| {
            let target = if is_relative(spec) { resolve_file(&normalize(&from_dir.join(spec))) } else if is_package_name(spec) { resolve_package(spec, &from_dir).ok() } else { None }?;
            Some(enqueue(target, &mut queue))
        });
        packages.modules.insert(key, rewritten);
    }
    Ok(packages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A scratch project folder with these files (path → text), removed on drop.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str, files: &[(&str, &str)]) -> Folder {
            let dir = std::env::temp_dir().join(format!("karka-packages-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for (path, text) in files {
                let file = dir.join(path);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, text).unwrap();
            }
            Folder(dir.canonicalize().unwrap())
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn scene(text: &str) -> (Map<String, Value>, Vec<String>) {
        let sources = Map::from_iter([("scenes/A.tsx".to_string(), json!(text))]);
        (sources, vec!["scenes/A.tsx".to_string()])
    }

    #[test]
    fn finds_import_names() {
        let src = r#"import a from "./a"; import * as T from 'three'; export { x } from "@s/p/q"; import "side"; const m = import("lazy"); Array.from("abc");"#;
        assert_eq!(specifiers(src), ["./a", "three", "@s/p/q", "side", "lazy"]);
        assert!(is_package_name("three") && is_package_name("@s/p/q") && is_package_name("three/addons/x.js"));
        assert!(!is_package_name("./a") && !is_package_name("solid-js") && !is_package_name("fs") && !is_package_name("node:fs") && !is_package_name("https://x/y.js"));
        assert_eq!(split_name("three"), ("three".into(), ".".into()));
        assert_eq!(split_name("three/addons/x.js"), ("three".into(), "./addons/x.js".into()));
        assert_eq!(split_name("@s/p/q/r"), ("@s/p".into(), "./q/r".into()));
        assert_eq!(split_name("@s/p"), ("@s/p".into(), ".".into()));
    }

    #[test]
    fn scene_imports_follow_project_files_only() {
        let sources = Map::from_iter([
            ("scenes/A.tsx".to_string(), json!(r#"import { b } from "../lib/b"; import x from "three"; import s from "solid-js";"#)),
            ("lib/b.ts".to_string(), json!(r#"import y from "lodash-es"; export const b = 1;"#)),
            ("vite.config.ts".to_string(), json!(r#"import v from "vite";"#)),
        ]);
        let names = reachable(&sources, &["scenes/A.tsx".to_string()]).1;
        assert_eq!(names.into_iter().collect::<Vec<_>>(), ["lodash-es", "three"], "not solid-js (built in), not vite (unused file)");
    }

    #[test]
    fn bundles_a_package_with_exports_relative_files_and_dependencies() {
        let project = Folder::new(
            "basic",
            &[
                ("node_modules/three/package.json", r#"{"name":"three","version":"1.2.3","exports":{".":{"import":"./build/three.module.js","require":"./build/three.cjs"},"./addons/*":"./examples/jsm/*"}}"#),
                ("node_modules/three/build/three.module.js", r#"import { core } from './three.core.js'; import dep from "tiny"; export const T = core + dep;"#),
                ("node_modules/three/build/three.core.js", "export const core = 1;"),
                ("node_modules/three/build/three.cjs", "module.exports = {};"),
                ("node_modules/three/examples/jsm/controls/Orbit.js", r#"import { T } from "three"; export default T;"#),
                ("node_modules/tiny/package.json", r#"{"name":"tiny","version":"0.1.0","module":"dist/tiny.mjs","main":"dist/tiny.cjs"}"#),
                ("node_modules/tiny/dist/tiny.mjs", "export default 2;"),
            ],
        );
        let (sources, entries) = scene(r#"import * as THREE from "three"; import O from "three/addons/controls/Orbit.js";"#);
        let packages = bundle(&project.0, &sources, &entries).unwrap();
        assert_eq!(packages.aliases["three"], "@npm/three@1.2.3/build/three.module.js");
        assert_eq!(packages.aliases["three/addons/controls/Orbit.js"], "@npm/three@1.2.3/examples/jsm/controls/Orbit.js");
        let main = &packages.modules["@npm/three@1.2.3/build/three.module.js"];
        assert!(main.contains("@npm/three@1.2.3/build/three.core.js"), "{main}");
        assert!(main.contains(r#""@npm/tiny@0.1.0/dist/tiny.mjs""#), "{main}");
        // The addon imports "three": the very same module, not a second copy.
        assert!(packages.modules["@npm/three@1.2.3/examples/jsm/controls/Orbit.js"].contains("@npm/three@1.2.3/build/three.module.js"));
        assert_eq!(packages.modules.len(), 4, "module, core, orbit, tiny; not the cjs build");
    }

    #[test]
    fn legacy_entry_fields_scoped_names_and_json() {
        let project = Folder::new(
            "legacy",
            &[
                ("node_modules/@acme/kit/package.json", r#"{"name":"@acme/kit","version":"2.0.0","main":"lib/index.js"}"#),
                ("node_modules/@acme/kit/lib/index.js", r#"import data from "../data.json"; export { helper } from './helper'; export const d = data;"#),
                ("node_modules/@acme/kit/lib/helper.js", "export const helper = 1;"),
                ("node_modules/@acme/kit/data.json", r#"{"a":[1,2]}"#),
            ],
        );
        let (sources, entries) = scene(r#"import { d } from "@acme/kit";"#);
        let packages = bundle(&project.0, &sources, &entries).unwrap();
        assert_eq!(packages.aliases["@acme/kit"], "@npm/@acme/kit@2.0.0/lib/index.js");
        assert_eq!(packages.modules["@npm/@acme/kit@2.0.0/data.json"], r#"export default {"a":[1,2]};"#);
        assert!(packages.modules["@npm/@acme/kit@2.0.0/lib/index.js"].contains(r#"from "@npm/@acme/kit@2.0.0/data.json""#));
        assert!(packages.modules["@npm/@acme/kit@2.0.0/lib/index.js"].contains("'@npm/@acme/kit@2.0.0/lib/helper.js'"));
    }

    #[test]
    fn a_commonjs_package_is_refused_and_a_missing_one_is_left_to_the_compiler() {
        let project = Folder::new("cjs", &[("node_modules/old/package.json", r#"{"name":"old","version":"1.0.0","main":"index.js"}"#), ("node_modules/old/index.js", "module.exports = { a: require('b') };")]);
        let (sources, entries) = scene(r#"import o from "old"; import m from "missing";"#);
        let error = bundle(&project.0, &sources, &entries).unwrap_err();
        assert!(error.contains("old is not an ES module package"), "{error}");
        let (sources, entries) = scene(r#"import m from "missing";"#);
        let packages = bundle(&project.0, &sources, &entries).unwrap();
        assert!(packages.aliases.is_empty() && packages.modules.is_empty(), "left to the compiler, which says how to install it");
    }

    #[cfg(unix)]
    #[test]
    fn follows_pnpm_symlinks_to_find_dependencies() {
        let project = Folder::new(
            "pnpm",
            &[
                (".pnpm/lib@1.0.0/node_modules/lib/package.json", r#"{"name":"lib","version":"1.0.0","exports":"./index.js"}"#),
                (".pnpm/lib@1.0.0/node_modules/lib/index.js", r#"import dep from "dep"; export default dep;"#),
                (".pnpm/lib@1.0.0/node_modules/dep/package.json", r#"{"name":"dep","version":"3.0.0","exports":"./d.js"}"#),
                (".pnpm/lib@1.0.0/node_modules/dep/d.js", "export default 3;"),
            ],
        );
        std::fs::create_dir_all(project.0.join("node_modules")).unwrap();
        std::os::unix::fs::symlink(project.0.join(".pnpm/lib@1.0.0/node_modules/lib"), project.0.join("node_modules/lib")).unwrap();
        let (sources, entries) = scene(r#"import l from "lib";"#);
        let packages = bundle(&project.0, &sources, &entries).unwrap();
        assert_eq!(packages.aliases["lib"], "@npm/lib@1.0.0/index.js");
        assert!(packages.modules["@npm/lib@1.0.0/index.js"].contains("@npm/dep@3.0.0/d.js"), "the dependency sits next to the real package, not in the project");
    }
}
