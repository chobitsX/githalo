//! Compile the supported Fluent patterns into static labels and typed formatters.
//! This module runs in the build script and resource tests, never in the app.
use fluent_syntax::ast::{
    Entry, Expression, InlineExpression, Pattern, PatternElement, VariantKey,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    fs,
    path::Path,
};

pub const BASE: &str = "en-US";
type Result<T> = std::result::Result<T, String>;
type Catalog = BTreeMap<String, Message>;

#[derive(Debug, Default)]
pub struct Message {
    vars: BTreeSet<String>,
    text: String,
    // An exact count selector, e.g. [1] and *[other]. No runtime FTL interpreter.
    select: Option<(String, Vec<(usize, String)>)>,
}

fn identifier(name: &str) -> bool {
    name.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    }) && name.starts_with(|c: char| c.is_ascii_lowercase())
}

fn pattern(p: &Pattern<&str>, mac: bool, vars: &mut BTreeSet<String>) -> Result<String> {
    let mut text = String::new();
    for element in &p.elements {
        match element {
            PatternElement::TextElement { value } => text.push_str(value),
            PatternElement::Placeable {
                expression: Expression::Inline(expr),
            } => match expr {
                InlineExpression::VariableReference { id } => {
                    if !identifier(id.name) {
                        return Err(format!("invalid parameter {}", id.name));
                    }
                    let name = id.name.replace('-', "_");
                    vars.insert(name.clone());
                    write!(text, "{{{name}}}").unwrap();
                }
                InlineExpression::StringLiteral { value } => {
                    let literal = fluent_syntax::unicode::unescape_unicode_to_string(value);
                    if literal.contains(['{', '}']) {
                        return Err("literal braces are not supported".into());
                    }
                    text.push_str(&literal);
                }
                InlineExpression::TermReference {
                    id,
                    attribute: None,
                    arguments: None,
                } => {
                    text.push_str(match (id.name, mac) {
                        ("primary", true) => "⌘",
                        ("primary", false) => "Ctrl+",
                        ("primary-shift", true) => "⇧⌘",
                        ("primary-shift", false) => "Ctrl+Shift+",
                        _ => return Err(format!("unknown shortcut -{}", id.name)),
                    });
                }
                _ => return Err("unsupported inline expression".into()),
            },
            _ => return Err("a selector must be the whole message".into()),
        }
    }
    if text.trim().is_empty() {
        return Err("empty translation".into());
    }
    Ok(text)
}

fn message(p: &Pattern<&str>, mac: bool) -> Result<Message> {
    let mut entry = Message::default();
    if let [
        PatternElement::Placeable {
            expression:
                Expression::Select {
                    selector: InlineExpression::VariableReference { id },
                    variants,
                },
        },
    ] = p.elements.as_slice()
    {
        if !identifier(id.name) {
            return Err(format!("invalid selector {}", id.name));
        }
        let key = id.name.replace('-', "_");
        entry.vars.insert(key.clone());
        let mut numbers = BTreeMap::new();
        for variant in variants {
            let text = pattern(&variant.value, mac, &mut entry.vars)?;
            match &variant.key {
                VariantKey::NumberLiteral { value } if !variant.default => {
                    let n = value
                        .parse()
                        .map_err(|_| "expected a nonnegative integer")?;
                    if numbers.insert(n, text).is_some() {
                        return Err(format!("duplicate variant [{n}]"));
                    }
                }
                VariantKey::Identifier { name: "other" } if variant.default => entry.text = text,
                _ => return Err("use numeric variants and *[other]".into()),
            }
        }
        if entry.text.is_empty() {
            return Err("missing *[other]".into());
        }
        entry.select = Some((key, numbers.into_iter().collect()));
    } else {
        entry.text = pattern(p, mac, &mut entry.vars)?;
    }
    Ok(entry)
}

pub fn parse(source: &str, mac: bool) -> Result<Catalog> {
    let resource = fluent_syntax::parser::parse(source).map_err(|(_, errors)| {
        let e = &errors[0];
        let line = source.as_bytes()[..e.pos.start]
            .iter()
            .filter(|&&c| c == b'\n')
            .count()
            + 1;
        format!("line {line}: {e}")
    })?;
    let mut catalog = Catalog::new();
    for item in resource.body {
        match item {
            Entry::Message(m) => {
                let key = m.id.name;
                if !identifier(key) || !m.attributes.is_empty() {
                    return Err(format!("invalid key or attributes for {key}"));
                }
                let value = m.value.ok_or_else(|| format!("missing value for {key}"))?;
                let msg = message(&value, mac).map_err(|e| format!("{key}: {e}"))?;
                if catalog.insert(key.to_owned(), msg).is_some() {
                    return Err(format!("duplicate key {key}"));
                }
            }
            Entry::Comment(_) | Entry::GroupComment(_) | Entry::ResourceComment(_) => {}
            _ => return Err("expected messages or comments".into()),
        }
    }
    Ok(catalog)
}

pub fn validate(base: &Catalog, other: &Catalog) -> Result<Vec<String>> {
    for (id, item) in other {
        let original = base.get(id).ok_or_else(|| format!("unknown key {id}"))?;
        if item.vars != original.vars {
            return Err(format!(
                "{id}: expected {:?}, found {:?}",
                original.vars, item.vars
            ));
        }
    }
    Ok(base
        .keys()
        .filter(|k| !other.contains_key(*k))
        .cloned()
        .collect())
}

fn camel_case(id: &str) -> String {
    id.split('-')
        .map(|part| {
            let mut part = part.to_owned();
            part[..1].make_ascii_uppercase();
            part
        })
        .collect()
}

fn format_expression(template: &str, vars: &BTreeSet<String>) -> String {
    let mut args = String::new();
    for name in vars {
        if template.contains(&format!("{{{name}}}")) {
            write!(args, ", {name} = self.{name}").unwrap();
        }
    }
    if args.is_empty() {
        format!("{template:?}.to_owned()")
    } else {
        // format! starts with no spare capacity for many messages beginning
        // with a value. Budget a short value per placeholder at build time.
        let capacity = template.len() + 8 * template.matches('{').count();
        format!("super::formatted::<{capacity}>(format_args!({template:?}{args}))")
    }
}

fn render(item: &Message) -> String {
    let other = format_expression(&item.text, &item.vars);
    let Some((selector, variants)) = &item.select else {
        return other;
    };
    let mut code = format!("match *self.{selector} {{");
    for (n, template) in variants {
        write!(code, "{n} => {},", format_expression(template, &item.vars)).unwrap();
    }
    format!("{code} _ => {other} }}")
}

pub fn compile(catalogs: &BTreeMap<String, Catalog>) -> Result<String> {
    let base = catalogs.get(BASE).ok_or("missing en-US.ftl")?;
    let mut locales = vec![BASE];
    locales.extend(
        catalogs
            .keys()
            .map(String::as_str)
            .filter(|&tag| tag != BASE),
    );
    let mut code = String::from("define_languages! {\n");
    let mut codes = BTreeSet::new();
    if locales.len() > 256 {
        return Err("too many locales for the locale index".into());
    }
    for tag in &locales {
        let (language, region) = tag
            .split_once('-')
            .ok_or("expected a language-region tag")?;
        if !(2..=3).contains(&language.len())
            || !language.bytes().all(|c| c.is_ascii_lowercase())
            || region.len() != 2
            || !region.bytes().all(|c| c.is_ascii_uppercase())
            || !codes.insert(language)
        {
            return Err(format!("unsupported or duplicate language tag {tag}"));
        }
        let name = format!("language-{language}");
        if !base.get(&name).is_some_and(|m| m.vars.is_empty()) {
            return Err(format!("{BASE} needs a label for {name}"));
        }
        writeln!(
            code,
            "{} => ({language:?}, {tag:?}, LANGUAGE_{}),",
            camel_case(&tag.to_ascii_lowercase()),
            language.to_uppercase()
        )
        .unwrap();
    }
    code.push_str("}\npub mod msg {\nuse super::{Locale, LocalizedText};\n");
    for (id, fallback) in base {
        let entries: Vec<_> = locales
            .iter()
            .map(|&tag| catalogs[tag].get(id).unwrap_or(fallback))
            .collect();
        if fallback.vars.is_empty() {
            let key = id.to_uppercase().replace('-', "_");
            write!(code, "pub const {key}: LocalizedText = LocalizedText(&[").unwrap();
            for item in entries {
                write!(code, "{:?},", item.text).unwrap();
            }
            code.push_str("]);\n");
        } else {
            let key = camel_case(id);
            // Named fields let translators reorder variables without changing callers.
            let mut fields = String::new();
            let mut bounds = String::new();
            let mut params = String::new();
            for (i, name) in fallback.vars.iter().enumerate() {
                if entries
                    .iter()
                    .any(|m| m.select.as_ref().is_some_and(|(s, _)| s == name))
                {
                    writeln!(fields, "pub {name}: &'a usize,").unwrap();
                } else {
                    write!(bounds, ", T{i}: std::fmt::Display + ?Sized").unwrap();
                    write!(params, ", T{i}").unwrap();
                    writeln!(fields, "pub {name}: &'a T{i},").unwrap();
                }
            }
            writeln!(code, "pub struct {key}<'a{bounds}> {{ {fields} }}").unwrap();
            writeln!(code, "impl<'a{bounds}> {key}<'a{params}> {{ #[inline] pub fn render(self, locale: Locale) -> String {{ match locale {{").unwrap();
            for (tag, item) in locales.iter().zip(entries) {
                writeln!(
                    code,
                    "Locale::{} => {},",
                    camel_case(&tag.to_ascii_lowercase()),
                    render(item)
                )
                .unwrap();
            }
            code.push_str("} } }\n");
        }
    }
    code.push_str("}\n");
    Ok(code)
}

pub fn load(dir: &Path, mac: bool) -> Result<BTreeMap<String, Catalog>> {
    let mut catalogs = BTreeMap::new();
    for file in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = file.map_err(|e| e.to_string())?.path();
        if !path.extension().is_some_and(|ext| ext == "ftl") {
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or("invalid locale filename")?;
        let text = fs::read_to_string(&path).map_err(|e| e.to_string())?;
        let catalog = parse(&text, mac).map_err(|e| format!("{}: {e}", path.display()))?;
        catalogs.insert(name.to_owned(), catalog);
    }
    Ok(catalogs)
}

#[cfg(not(test))]
pub fn generate() -> Result<()> {
    let mac = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos");
    let catalogs = load(Path::new("locales"), mac)?;
    let base = catalogs.get(BASE).ok_or("missing en-US.ftl")?;
    for (locale, entries) in &catalogs {
        let missing = validate(base, entries).map_err(|e| format!("{locale}: {e}"))?;
        if !missing.is_empty() {
            println!(
                "cargo:warning={locale}: {} missing translations will use English",
                missing.len()
            );
        }
    }
    let out = std::env::var_os("OUT_DIR").ok_or("missing OUT_DIR")?;
    fs::write(Path::new(&out).join("messages.rs"), compile(&catalogs)?).map_err(|e| e.to_string())
}
