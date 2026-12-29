//! Finds mutants in Rust source: one small change each, at an exact place.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use proc_macro2::Span;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Arm, Attribute, BinOp, ExprBinary, ExprLit, ExprUnary, ItemFn, ItemMod, Lit, Meta, Pat, UnOp,
};

/// One change to one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mutant {
    /// The file, relative to the project, with `/` between its parts.
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub original: &'static str,
    pub replacement: &'static str,
    range: Range<usize>,
    source: Arc<str>,
}

impl Mutant {
    /// Where in the file the change starts, in bytes from 0.
    pub(crate) fn offset(&self) -> usize {
        self.range.start
    }

    /// The whole file as it was found.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The whole file with this change made.
    pub fn mutated(&self) -> String {
        let mut text = self.source.to_string();
        text.replace_range(self.range.clone(), self.replacement);
        text
    }

    /// The changed line before and after, with up to `context` lines around it.
    pub fn diff(&self, context: usize) -> Diff<'_> {
        let lines: Vec<&str> = self.source.lines().collect();
        // An operator never spans lines, so exactly one line changes.
        let at = self.line - 1;
        let start = self.source[..self.range.start]
            .rfind('\n')
            .map_or(0, |newline| newline + 1);
        let column = self.range.start - start;
        let mut mutated = lines[at].to_owned();
        mutated.replace_range(column..column + self.original.len(), self.replacement);
        Diff {
            line: self.line,
            column,
            before: lines[at.saturating_sub(context)..at].to_vec(),
            original: lines[at],
            mutated,
            after: lines[at + 1..lines.len().min(at + 1 + context)].to_vec(),
        }
    }
}

/// The line a mutant changes, and the lines around it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diff<'src> {
    /// The changed line's number, from 1.
    pub line: usize,
    /// Where in the line the change starts, in bytes from 0.
    pub column: usize,
    pub before: Vec<&'src str>,
    pub original: &'src str,
    pub mutated: String,
    pub after: Vec<&'src str>,
}

impl fmt::Display for Mutant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            file,
            line,
            column,
            original,
            replacement,
            ..
        } = self;
        write!(f, "{file}:{line}:{column} ")?;
        if replacement.is_empty() {
            write!(f, "delete `{original}`")
        } else {
            write!(f, "replace `{original}` with `{replacement}`")
        }
    }
}

/// Finds every mutant of one Rust file, in source order. Test code is left alone.
///
/// # Errors
///
/// Fails when the file is not valid Rust.
pub fn find(file: &str, source: &str) -> Result<Vec<Mutant>> {
    let parsed = syn::parse_file(source).with_context(|| format!("cannot parse {file}"))?;
    let mut finder = Finder::default();
    finder.visit_file(&parsed);
    finder
        .found
        .sort_by_key(|(span, ..)| span.byte_range().start);

    let source: Arc<str> = source.into();
    finder
        .found
        .into_iter()
        .map(|(span, original, replacement)| {
            let range = span.byte_range();
            // syn drops a byte order mark or `#!` line before it counts bytes.
            ensure!(
                source.get(range.clone()) == Some(original),
                "{file} starts with a byte order mark or a #! line, which mutfork cannot mutate"
            );
            Ok(Mutant {
                file: file.to_owned(),
                line: span.start().line,
                column: span.start().column + 1,
                original,
                replacement,
                range,
                source: Arc::clone(&source),
            })
        })
        .collect()
}

#[derive(Default)]
struct Finder {
    found: Vec<(Span, &'static str, &'static str)>,
}

impl<'ast> Visit<'ast> for Finder {
    fn visit_expr_binary(&mut self, node: &'ast ExprBinary) {
        if let Some((original, replacement)) = swapped(&node.op) {
            self.found.push((node.op.span(), original, replacement));
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_unary(&mut self, node: &'ast ExprUnary) {
        if let UnOp::Not(not) = &node.op {
            self.found.push((not.span(), "!", ""));
        }
        visit::visit_expr_unary(self, node);
    }

    fn visit_expr_lit(&mut self, node: &'ast ExprLit) {
        if let Lit::Bool(literal) = &node.lit {
            let (original, replacement) = if literal.value {
                ("true", "false")
            } else {
                ("false", "true")
            };
            self.found.push((literal.span(), original, replacement));
        }
    }

    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if !is_test(&node.attrs) {
            visit::visit_item_mod(self, node);
        }
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if !is_test(&node.attrs) {
            visit::visit_item_fn(self, node);
        }
    }

    fn visit_arm(&mut self, node: &'ast Arm) {
        if !is_test(&node.attrs) {
            visit::visit_arm(self, node);
        }
    }

    fn visit_attribute(&mut self, _: &'ast Attribute) {}

    // `true =>` made `false =>` is a second arm for the same value, not a mutant.
    // The `if` of an arm is code, though syn has it in the pattern.
    fn visit_pat(&mut self, node: &'ast Pat) {
        if let Pat::Guard(guarded) = node {
            self.visit_expr(&guarded.guard);
        }
    }
}

/// The operator's text, and what a mutant has in its place.
pub(crate) fn swapped(op: &BinOp) -> Option<(&'static str, &'static str)> {
    Some(match op {
        BinOp::Add(_) => ("+", "-"),
        BinOp::Sub(_) => ("-", "+"),
        BinOp::Mul(_) => ("*", "/"),
        BinOp::Div(_) => ("/", "*"),
        BinOp::Rem(_) => ("%", "*"),
        BinOp::AddAssign(_) => ("+=", "-="),
        BinOp::SubAssign(_) => ("-=", "+="),
        BinOp::MulAssign(_) => ("*=", "/="),
        BinOp::DivAssign(_) => ("/=", "*="),
        BinOp::And(_) => ("&&", "||"),
        BinOp::Or(_) => ("||", "&&"),
        BinOp::Eq(_) => ("==", "!="),
        BinOp::Ne(_) => ("!=", "=="),
        BinOp::Lt(_) => ("<", "<="),
        BinOp::Le(_) => ("<=", "<"),
        BinOp::Gt(_) => (">", ">="),
        BinOp::Ge(_) => (">=", ">"),
        _ => return None,
    })
}

/// Whether an item or match arm is `#[cfg(test)]`, `#[test]`, or a test of another harness.
// shortcut: `cfg(all(test, ..))` is not recognised; parse the predicate when a project needs it.
fn is_test(attributes: &[Attribute]) -> bool {
    attributes.iter().any(|attribute| {
        let path = attribute.path();
        let named_test = path
            .segments
            .last()
            .is_some_and(|last| last.ident == "test");
        let cfg_test = path.is_ident("cfg")
            && matches!(&attribute.meta, Meta::List(list) if list.tokens.to_string() == "test");
        named_test || cfg_test
    })
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use super::*;

    fn shown(source: &str) -> Vec<String> {
        let mutants = find("src/lib.rs", source).unwrap();
        mutants.iter().map(Mutant::to_string).collect()
    }

    #[test]
    fn finds_each_operator_in_source_order() {
        let source = "fn f(a: i32, b: i32) -> bool {\n    a + b <= 3 && !(a == b) || true\n}\n";
        assert_eq!(
            shown(source),
            [
                "src/lib.rs:2:7 replace `+` with `-`",
                "src/lib.rs:2:11 replace `<=` with `<`",
                "src/lib.rs:2:16 replace `&&` with `||`",
                "src/lib.rs:2:19 delete `!`",
                "src/lib.rs:2:23 replace `==` with `!=`",
                "src/lib.rs:2:29 replace `||` with `&&`",
                "src/lib.rs:2:32 replace `true` with `false`",
            ]
        );
    }

    #[test]
    fn finds_the_guard_of_a_match_arm_but_not_its_pattern() {
        let source = "fn f(a: i32, b: bool) -> i32 {\n    match (a, b) {\n        \
                      (0, true) if a < 3 => 1,\n        #[cfg(test)]\n        \
                      _ if a > 9 => 1 + 1,\n        _ => 2,\n    }\n}\n";
        assert_eq!(shown(source), ["src/lib.rs:3:24 replace `<` with `<=`"]);
    }

    #[test]
    fn changes_only_its_own_place_after_multibyte_text() {
        let source = "// höhe → größe\nfn f(a: u8) -> bool { \"ü\".len() > 1 && a > 1 }\n";
        let mutants = find("src/lib.rs", source).unwrap();
        assert_eq!(
            mutants[2].mutated(),
            "// höhe → größe\nfn f(a: u8) -> bool { \"ü\".len() > 1 && a >= 1 }\n"
        );
    }

    #[test]
    fn a_diff_has_the_changed_line_twice_and_what_is_around_it() {
        let source = "// é\nfn f(a: i32) -> bool {\n    \"é\".len() > 1 && a > 1\n}\n";
        let mutants = find("src/lib.rs", source).unwrap();
        let diff = mutants[2].diff(1);
        assert_eq!(
            diff,
            Diff {
                line: 3,
                column: 24,
                before: vec!["fn f(a: i32) -> bool {"],
                original: "    \"é\".len() > 1 && a > 1",
                mutated: "    \"é\".len() > 1 && a >= 1".to_owned(),
                after: vec!["}"],
            }
        );
        assert!(diff.original[diff.column..].starts_with("> 1"));
        // As far as the file goes, and no further.
        let whole = mutants[2].diff(9);
        assert_eq!((whole.before.len(), whole.after.len()), (2, 1));
    }

    #[test]
    fn a_diff_of_a_file_with_one_line_and_no_newline() {
        let mutants = find("src/lib.rs", "fn f(a: bool) -> bool { !a }").unwrap();
        let diff = mutants[0].diff(3);
        assert_eq!(diff.mutated, "fn f(a: bool) -> bool { a }");
        assert_eq!((diff.before.len(), diff.after.len()), (0, 0));
    }

    #[test]
    fn a_second_file_is_counted_from_its_own_start() {
        find("src/a.rs", "fn a() -> i32 { 1 + 1 }").unwrap();
        let second = find("src/b.rs", "fn b() -> i32 { 2 * 2 }").unwrap();
        assert_eq!(second[0].mutated(), "fn b() -> i32 { 2 / 2 }");
    }

    #[test]
    fn leaves_types_patterns_strings_comments_attributes_and_tests_alone() {
        let source = r##"
            #![doc = "a + b"]
            // a + b
            fn generic<T: Clone + Send>(v: &Vec<Vec<T>>, f: impl Fn(&T) -> bool) -> *const u8 {
                match f(&v[0][0]) { true => "a < b".as_ptr(), false => std::ptr::null() }
            }
            #[test]
            fn one() { assert!(1 + 1 == 2); let _ = 1 + 1; }
            #[tokio::test]
            async fn two() { let _ = 1 + 1; }
            #[cfg(test)]
            mod tests { fn helper() -> i32 { 1 + 1 } }
        "##;
        assert_eq!(shown(source), [""; 0]);
    }

    #[test]
    fn refuses_what_it_cannot_place_or_parse() {
        assert!(find("src/lib.rs", "\u{feff}fn f() -> bool { true }").is_err());
        assert!(find("src/lib.rs", "fn f( {").is_err());
    }
}
