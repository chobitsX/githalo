//! Parse all production Rust sources, including platform-specific and desktop code
//! even when this test is run in the headless configuration.
use std::fs;
use std::path::Path;

use proc_macro2::{TokenStream, TokenTree};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::visit::{self, Visit};
use syn::{Attribute, Expr, Lit, LitStr, Token};

#[path = "../build/locales.rs"]
mod locales;

type Args = Punctuated<Expr, Token![,]>;

#[derive(Default)]
struct Audit {
    errors: Vec<String>,
}

fn is_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("test")
            || (attr.path().is_ident("cfg")
                && attr.parse_args::<syn::Ident>().is_ok_and(|id| id == "test"))
    })
}

fn string(expr: &Expr) -> Option<&LitStr> {
    if let Expr::Lit(lit) = expr
        && let Lit::Str(text) = &lit.lit
    {
        return Some(text);
    }
    None
}

impl Audit {
    fn report(&mut self, text: &LitStr, reason: &str) {
        self.errors.push(format!(
            "{}: {reason}: {:?}",
            text.span().start().line,
            text.value().chars().take(80).collect::<String>()
        ));
    }

    // A bare English label bypasses the Chinese UI. Limit this check to
    // presentation arguments, never IDs, command flags or protocol strings.
    fn check_label(&mut self, name: &str, args: &Args) {
        let index = match name {
            "child" | "dialog_heading" | "tooltip" | "aria_label" | "review_detail"
            | "section_label" | "action" | "daily_error" | "ok_or" | "Err" => 0,
            "text_button" | "command_button" | "danger_button" | "menu_item" => 1,
            "icon_button" | "icon_text_button" => 2,
            _ => return,
        };
        if let Some(lit) = args.get(index).and_then(string) {
            let value = lit.value();
            if value
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|word| word.len() >= 3)
                && !matches!(
                    value.as_str(),
                    "GitHalo"
                        | "GitHub"
                        | "UTF-8"
                        | "Worktree"
                        | "Stash / Shelf"
                        | "Cherry-pick / Revert / Reset"
                        | "Cherry-pick"
                        | "Cherry-pick…"
                        | "http:// · https:// · socks5:// · socks5h://"
                )
            {
                self.report(lit, "use a bilingual label");
            }
        }
    }

    // Opaque macro DSLs are not Rust expressions. Still check their literals.
    fn tokens(&mut self, tokens: TokenStream) {
        for token in tokens {
            match token {
                TokenTree::Group(group) => self.tokens(group.stream()),
                TokenTree::Literal(lit) => {
                    if let Ok(text) = syn::parse2::<LitStr>(TokenTree::Literal(lit).into()) {
                        self.visit_lit_str(&text);
                    }
                }
                _ => {}
            }
        }
    }
}

impl<'ast> Visit<'ast> for Audit {
    fn visit_attribute(&mut self, _: &'ast Attribute) {}

    fn visit_item_mod(&mut self, item: &'ast syn::ItemMod) {
        if !is_test(&item.attrs) {
            visit::visit_item_mod(self, item);
        }
    }

    fn visit_item_fn(&mut self, item: &'ast syn::ItemFn) {
        if !is_test(&item.attrs) {
            visit::visit_item_fn(self, item);
        }
    }

    fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
        if let Expr::Path(path) = &*call.func
            && let Some(name) = path.path.segments.last()
        {
            self.check_label(&name.ident.to_string(), &call.args);
        }
        visit::visit_expr_call(self, call);
    }

    fn visit_expr_method_call(&mut self, call: &'ast syn::ExprMethodCall) {
        self.check_label(&call.method.to_string(), &call.args);
        visit::visit_expr_method_call(self, call);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        if let Ok(args) = Args::parse_terminated.parse2(mac.tokens.clone()) {
            for arg in &args {
                self.visit_expr(arg);
            }
        } else {
            self.tokens(mac.tokens.clone());
        }
    }

    fn visit_lit_str(&mut self, text: &'ast LitStr) {
        if text.value().chars().any(|c| {
            matches!(
                c,
                '\u{3400}'..='\u{9fff}' | '。' | '，' | '、' | '（' | '）' | '：' | '；'
            )
        }) {
            self.report(text, "move user-facing text into locales/*.ftl");
        }
    }
}

fn scan(dir: &Path, errors: &mut Vec<String>) {
    for entry in fs::read_dir(dir).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if entry.file_type().unwrap().is_dir() {
            scan(&path, errors);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            let content = fs::read_to_string(&path).unwrap();
            let ast =
                syn::parse_file(&content).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            let mut audit = Audit::default();
            audit.visit_file(&ast);
            errors.extend(
                audit
                    .errors
                    .iter()
                    .map(|e| format!("{}:{e}", path.display())),
            );
        }
    }
}

#[test]
fn production_strings_are_localized() {
    let mut errors = Vec::new();
    scan(Path::new("src"), &mut errors);
    errors.sort();
    assert!(
        errors.is_empty(),
        "Unlocalized messages:\n{}",
        errors.join("\n")
    );
}

#[test]
fn audit_rejects_inline_text_even_inside_macros_and_language_branches() {
    let mut audit = Audit::default();
    audit.visit_file(&syn::parse_quote! {
        fn render() {
            // 注释
            tr!(COMMON_CANCEL);
            tr_format!(DiffCount, diff_count = files.len());
            dialog_heading("确认");
            view.aria_label("New branch");
            text_button("button-id", "Save", true);
            format!("{} {}", id, "说明");
            tr("名称", "Name");
            if is_zh() { "打开" } else { "Open" };
        }
        #[cfg(test)] mod fixtures { const NAME: &str = "中文路径"; }
    });
    assert_eq!(audit.errors.len(), 6, "{:?}", audit.errors);
}

#[test]
fn all_shipped_catalogs_are_complete_for_both_shortcut_styles() {
    for mac in [true, false] {
        let catalogs = locales::load(Path::new("locales"), mac).unwrap();
        let base = &catalogs[locales::BASE];
        assert!(catalogs.contains_key("zh-CN"));
        for (tag, catalog) in &catalogs {
            let missing = locales::validate(base, catalog).unwrap();
            assert!(missing.is_empty(), "{tag} is missing {missing:?}");
        }
        let generated = locales::compile(&catalogs).unwrap();
        assert!(generated.contains(if mac { "⇧⌘" } else { "Ctrl+Shift+" }));
    }
}

#[test]
fn compiler_uses_english_for_an_incomplete_locale_including_formatters() {
    let en = locales::parse(
        "language-en = English\nlanguage-de = German\nsave = Save\nprogress = Loading { $path }\n",
        false,
    )
    .unwrap();
    let de = locales::parse("language-de = Deutsch\n", false).unwrap();
    assert_eq!(
        locales::validate(&en, &de).unwrap(),
        ["language-en", "progress", "save"]
    );
    let catalogs = std::collections::BTreeMap::from([("de-DE".into(), de), ("en-US".into(), en)]);
    let code = locales::compile(&catalogs).unwrap();
    assert!(code.find("EnUs =>").unwrap() < code.find("DeDe =>").unwrap());
    assert!(code.contains(r#"LocalizedText(&["Save","Save","#));
    let translations: Vec<_> = code
        .lines()
        .filter(|line| line.contains("Loading {path}"))
        .collect();
    assert_eq!(translations.len(), 2);
    assert!(translations[1].starts_with("Locale::DeDe"));
}

#[test]
fn invalid_resources_and_inconsistent_arguments_are_rejected() {
    for bad in [
        "one = a\none = b",
        "no-value =",
        "foo = { $name",
        "bad = { other-key }",
        "bad = { $n ->\n [1] a\n [1] b\n *[other] c\n }",
    ] {
        assert!(locales::parse(bad, false).is_err(), "accepted {bad}");
    }
    let base = locales::parse("tag = Created { $name } at { $commit }", false).unwrap();
    for mismatched in [
        "tag = { $name }",
        "tag = { $name } { $oid }",
        "other = unused",
    ] {
        let other = locales::parse(mismatched, false).unwrap();
        assert!(locales::validate(&base, &other).is_err());
    }
    let reordered = locales::parse("tag = 在 { $commit } 创建 { $name }", false).unwrap();
    assert!(locales::validate(&base, &reordered).unwrap().is_empty());
}
