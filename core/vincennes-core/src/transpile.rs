//! TypeScript and JSX to plain JavaScript modules, plus the two imports that bundlers allow and
//! browsers don't: stylesheets and JSON.

use oxc::allocator::Allocator;
use oxc::ast::ast::{ImportDeclaration, ImportDeclarationSpecifier, Program, Statement};
use oxc::codegen::Codegen;
use oxc::diagnostics::OxcDiagnostic;
use oxc::parser::{ParseOptions, Parser};
use oxc::semantic::SemanticBuilder;
use oxc::span::{SourceType, Span};
use oxc::transformer::{TransformOptions, Transformer};
use std::path::Path;

/// The parser recurses. Hostile nesting must not overflow the stack, which would end the app, so
/// the work runs on a thread whose stack fits the largest file allowed. Untouched pages cost nothing.
const STACK: usize = 1 << 30;
const MAX_SOURCE: usize = 512 * 1024;
const MAX_NESTING: usize = 400;

pub fn to_js(name: &str, source: &str) -> Result<String, String> {
    convert(name, source, &|_| None)
}

/// Like [`to_js`], but `resolve` may replace what an import points at.
pub fn convert(name: &str, source: &str, resolve: &(dyn Fn(&str) -> Option<String> + Sync)) -> Result<String, String> {
    if source.len() > MAX_SOURCE {
        return Err("this file is too large to run here".into());
    }
    if nesting(source) > MAX_NESTING {
        return Err("this code is nested too deeply to run here".into());
    }
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn_scoped(scope, || compile(name, source, resolve))
            .map_err(|_| "there is not enough memory to read this file".to_owned())?
            .join()
            .unwrap_or_else(|_| Err("this file could not be read".into()))
    })
}

fn nesting(source: &str) -> usize {
    let (mut depth, mut most) = (0usize, 0usize);
    for b in source.bytes() {
        match b {
            b'(' | b'[' | b'{' => {
                depth += 1;
                most = most.max(depth);
            }
            b')' | b']' | b'}' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    most
}

fn first_error<'d>(source: &str, diagnostics: impl IntoIterator<Item = &'d OxcDiagnostic>) -> Option<String> {
    let error = diagnostics.into_iter().next()?;
    let at = error.labels.first().map_or(0, |l| l.offset() as usize).min(source.len());
    let line = source.as_bytes()[..at].iter().filter(|b| **b == b'\n').count() + 1;
    Some(format!("{} (line {line})", error.message))
}

fn compile(name: &str, source: &str, resolve: &(dyn Fn(&str) -> Option<String> + Sync)) -> Result<String, String> {
    let ext = name.rsplit_once('.').map_or("", |(_, e)| e);
    let typed = matches!(ext, "ts" | "tsx");
    let allocator = Allocator::default();
    let first_type = match ext {
        "ts" => SourceType::ts(),
        "tsx" => SourceType::tsx(),
        "jsx" => SourceType::jsx(),
        // A classic script may use names and syntax that a module may not.
        _ => SourceType::unambiguous(),
    };
    let mut source_type = first_type;
    let options = ParseOptions { build_module_record: true, ..ParseOptions::default() };
    let mut parsed = Parser::new(&allocator, source, source_type).with_options(options).parse();
    let mut jsx = ext == "jsx";
    if parsed.diagnostics.has_errors() && !typed && !jsx {
        source_type = SourceType::jsx();
        let again = Parser::new(&allocator, source, source_type).with_options(options).parse();
        if !again.diagnostics.has_errors() {
            parsed = again;
            jsx = true;
        }
    }
    if let Some(error) = first_error(source, parsed.diagnostics.errors()) {
        return Err(error);
    }

    let mut edits = import_edits(&parsed.program, resolve);
    if let Some(record) = &parsed.module_record {
        for import in &record.dynamic_imports {
            let raw = import.module_request.source_text(source);
            let target = raw.trim_matches(['"', '\'', '`']);
            if raw.len() == target.len() + 2 {
                edits.extend(resolve(target).map(|to| (import.module_request, quote(&to))));
            }
        }
    }
    let edited = apply(source, edits);
    if !typed && !jsx {
        return Ok(edited);
    }

    let parsed = Parser::new(&allocator, allocator.alloc_str(&edited), source_type).parse();
    let mut program = parsed.program;
    let semantic = SemanticBuilder::new().with_enum_eval(true).build(&program);
    if let Some(error) = first_error(&edited, parsed.diagnostics.errors().chain(semantic.diagnostics.errors())) {
        return Err(error);
    }
    let done = Transformer::new(&allocator, Path::new(name), &TransformOptions::default())
        .build_with_scoping(semantic.semantic.into_scoping(), &mut program);
    if let Some(error) = first_error(&edited, done.diagnostics.errors()) {
        return Err(error);
    }
    Ok(Codegen::new().build(&program).code)
}

fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

fn apply(source: &str, mut edits: Vec<(Span, String)>) -> String {
    edits.sort_by_key(|(span, _)| span.start);
    let mut out = String::with_capacity(source.len());
    let mut at = 0;
    for (span, new) in edits {
        let (start, end) = (span.start as usize, span.end as usize);
        out.push_str(&source[at..start]);
        out.push_str(&new);
        // Later lines keep their numbers in error messages.
        out.extend(source[start..end].matches('\n'));
        at = end;
    }
    out.push_str(&source[at..]);
    out
}

fn import_edits(program: &Program<'_>, resolve: &dyn Fn(&str) -> Option<String>) -> Vec<(Span, String)> {
    let mut edits = Vec::new();
    for statement in &program.body {
        let source = match statement {
            Statement::ImportDeclaration(import) => {
                if import.import_kind.is_type() {
                    continue;
                }
                let target = import.source.value.as_str().unwrap_or("");
                let path = target.split(['?', '#']).next().unwrap_or("");
                if path.ends_with(".css") {
                    edits.push((import.span, stylesheet(import, &resolve(target).unwrap_or_else(|| target.to_owned()))));
                    continue;
                }
                if path.ends_with(".json") && target.starts_with('.') {
                    edits.push((import.span, json_data(import, &resolve(target).unwrap_or_else(|| target.to_owned()))));
                    continue;
                }
                &import.source
            }
            Statement::ExportFromDeclaration(export) => &export.source,
            Statement::ExportAllDeclaration(export) => &export.source,
            _ => continue,
        };
        edits.extend(resolve(source.value.as_str().unwrap_or("")).map(|to| (source.span, quote(&to))));
    }
    edits
}

fn stylesheet(import: &ImportDeclaration<'_>, target: &str) -> String {
    let mut code = format!(
        "{{const l=document.createElement(\"link\");l.rel=\"stylesheet\";l.href=new URL({},import.meta.url).href;document.head.append(l)}}",
        quote(target)
    );
    // `styles.title` from a CSS module: nothing renames the classes here, so each name is itself.
    bind(import, &mut code, "new Proxy({}, {get: (_, name) => String(name)})");
    code
}

fn json_data(import: &ImportDeclaration<'_>, target: &str) -> String {
    let mut code = String::new();
    bind(import, &mut code, &format!("(await (await fetch(new URL({}, import.meta.url))).json())", quote(target)));
    code
}

/// Declares the imported names from one value, as if it were the module's default export.
fn bind(import: &ImportDeclaration<'_>, code: &mut String, value: &str) {
    let specifiers = import.specifiers.iter().flatten().collect::<Vec<_>>();
    if specifiers.is_empty() {
        return;
    }
    let holder = format!("__import{}", import.span.start);
    code.push_str(&format!("const {holder} = {value};"));
    for specifier in specifiers {
        let (local, from) = match specifier {
            ImportDeclarationSpecifier::ImportDefaultSpecifier(s) => (&s.local, holder.clone()),
            ImportDeclarationSpecifier::ImportNamespaceSpecifier(s) => (&s.local, format!("{{default: {holder}, ...{holder}}}")),
            ImportDeclarationSpecifier::ImportSpecifier(s) if s.imported.name() == "default" => (&s.local, holder.clone()),
            ImportDeclarationSpecifier::ImportSpecifier(s) => (&s.local, format!("{holder}[{}]", quote(s.imported.name().as_str()))),
        };
        code.push_str(&format!("const {} = {from};", local.name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_javascript_is_untouched() {
        for source in [
            "const a = 1;\nexport default a;\n",
            "var await = 2; with (Math) { document.title = max(1, await) }",
            "// comment kept\nif (1 < 2) { console.log(`a${1}b`) }",
        ] {
            assert_eq!(to_js("a.js", source).unwrap(), source);
        }
    }

    #[test]
    fn typescript_loses_its_types() {
        let js = to_js("a.ts", "import type { X } from './x';\nimport { Y } from './y';\nenum E { A = 1, B }\ninterface I { a: number }\nexport const f = <T,>(v: T, y?: Y): T => v as T;\nexport const e: E = E.B!;\n").unwrap();
        for gone in ["interface", "import", ": T", " as ", "enum", "?:"] {
            assert!(!js.contains(gone), "{gone} in {js}");
        }
        assert!(js.contains("export const f") && js.contains("E[\"B\"]"), "{js}");
    }

    #[test]
    fn jsx_uses_the_automatic_runtime() {
        for name in ["App.tsx", "App.jsx", "App.js"] {
            let js = to_js(name, "import { useState } from \"react\";\nexport default function App() { const [n, set] = useState(0); return <button onClick={() => set(n + 1)}>{n}</button>; }").unwrap();
            assert!(
                js.contains("\"react/jsx-runtime\"") && js.contains("from \"react\"") && js.contains("export default function App"),
                "{js}"
            );
            assert!(!js.contains("<button") && !js.contains("React.createElement"));
        }
    }

    #[test]
    fn stylesheets_become_links() {
        let js = to_js(
            "App.jsx",
            "import './app.css';\nimport styles from './x.module.css';\nexport default () => <p className={styles.big}>x</p>;",
        )
        .unwrap();
        assert!(js.contains("new URL(\"./app.css\",import.meta.url)") || js.contains("new URL(\"./app.css\", import.meta.url)"), "{js}");
        assert!(js.contains("const styles =") && !js.contains("import \"./app.css\"") && !js.contains("from \"./x.module.css\""), "{js}");
        let plain = to_js("a.js", "import './app.css';\nlet a = 1;").unwrap();
        assert!(plain.starts_with("{const l=") && plain.ends_with("\nlet a = 1;"));
    }

    #[test]
    fn json_imports_are_fetched() {
        let js = to_js("a.ts", "import data, { rows as r } from './d.json';\nimport * as all from './d.json';\nexport const n: number = data.n + r.length + all.n;").unwrap();
        assert!(
            js.contains("await fetch(new URL(\"./d.json\", import.meta.url))")
                && js.contains("[\"rows\"]")
                && js.contains("default: __import"),
            "{js}"
        );
        assert!(!js.contains("from \"./d.json\""));
    }

    #[test]
    fn errors_carry_their_line() {
        let error = to_js("a.tsx", "const a = 1;\n\nconst = 2;").unwrap_err();
        assert!(error.contains("(line 3)"), "{error}");
        assert!(to_js("a.js", "let a = 1;\nlet a = 2 +;").unwrap_err().contains("(line 2)"));
        assert!(to_js("App.jsx", "export default () => <div>").is_err());
        // An import that spans lines does not shift what follows.
        assert!(to_js("a.ts", "import {\n a\n} from './a.json';\nlet x: = 1;").unwrap_err().contains("(line 4)"));
    }

    #[test]
    fn imports_can_be_redirected() {
        let to = |s: &str| s.strip_prefix("./").map(|s| format!("#app/{s}"));
        let js = convert(
            "a.js",
            "import a from './a';\nexport * from './b';\nexport { c } from \"./c\";\nimport('./d');\nimport react from 'react';",
            &to,
        )
        .unwrap();
        assert_eq!(js, "import a from \"#app/a\";\nexport * from \"#app/b\";\nexport { c } from \"#app/c\";\nimport(\"#app/d\");\nimport react from 'react';");
    }

    /// Each of these recurses once per few bytes in some stage. A stack overflow would abort the test run.
    #[test]
    fn hostile_nesting_is_survived() {
        let n = MAX_SOURCE;
        for (name, source) in [
            ("a.js", "(".repeat(n)),
            ("a.js", format!("x={}1", "!".repeat(n - 10))),
            ("a.ts", format!("x={}1", "!".repeat(n - 10))),
            ("a.ts", format!("x={}1", "a=>".repeat(n / 3 - 10))),
            ("a.ts", format!("x={}1", "1+".repeat(n / 2 - 10))),
            ("a.ts", format!("x={}1", "1**".repeat(n / 3 - 10))),
            ("a.ts", format!("x={}1", "a?1:".repeat(n / 4 - 10))),
            ("a.ts", format!("{};", "if(1);else ".repeat(n / 12))),
            ("a.ts", format!("x=a{}", ".b".repeat(n / 2 - 10))),
            ("a.tsx", format!("x={}", "<a>".repeat(n / 3 - 10))),
            ("a.tsx", format!("x={}{}", "<a>".repeat(n / 7 - 10), "</a>".repeat(n / 7 - 10))),
            ("a.ts", format!("type X={}1", "keyof ".repeat(n / 6 - 10))),
        ] {
            let _ = to_js(name, &source);
        }
    }
}
