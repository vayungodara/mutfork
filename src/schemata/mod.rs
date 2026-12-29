//! Puts all mutants of a project into one build, each behind a switch.
//!
//! `a < b` becomes `crate::__mutfork::compare!(7, a, < <=, b)`: the text of the
//! operands stays as it is, on the lines it was on, so what the compiler says of
//! a line is about that line of the project. Mutant 7 is the seventh that
//! [`project::mutants`](crate::project::mutants) found, counted from 1.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Range, RangeInclusive};
use std::path::Path;

use anyhow::{Context, Result};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    BinOp, Block, Expr, ExprBinary, ExprConst, ExprLit, ExprRepeat, ExprUnary, GenericArgument,
    ImplItemConst, ImplItemFn, ItemConst, ItemFn, ItemStatic, Lit, Signature, TraitItemConst,
    TraitItemFn, TypeArray, UnOp, Variant,
};

use crate::mutate::{self, Mutant};

const RUNTIME: &str = include_str!("runtime.rs");
/// Where the runtime goes in the project. No file is made beside the project's
/// own, where cargo might take it for a program.
const RUNTIME_FILE: &str = ".mutfork/runtime.rs";

/// A project whose mutants are in one build.
#[derive(Debug)]
pub struct Schemata {
    /// How many mutants there are, in the build or not.
    count: usize,
    sources: BTreeMap<String, Source>,
}

#[derive(Debug)]
struct Source {
    text: String,
    /// Whether a crate starts here, which has to declare the runtime.
    root: bool,
    sites: Vec<Site>,
}

/// One mutant's place in one file.
#[derive(Debug)]
struct Site {
    mutant: usize,
    lines: RangeInclusive<usize>,
    /// What stands in front of the operands, and what replaces the operator.
    open: String,
    operator: Range<usize>,
    between: String,
    /// The whole expression, operands and all.
    whole: Range<usize>,
}

impl Schemata {
    /// Finds which mutants can be switched, in the project's files.
    ///
    /// # Errors
    ///
    /// Fails when a file cannot be read or parsed.
    pub fn new(root: &Path, files: &[String], mutants: &[Mutant]) -> Result<Self> {
        let mut by_file: BTreeMap<&str, BTreeMap<usize, usize>> = BTreeMap::new();
        for (index, mutant) in mutants.iter().enumerate() {
            let places = by_file.entry(&mutant.file).or_default();
            places.insert(mutant.offset(), index + 1);
        }
        let mut sources = BTreeMap::new();
        for file in files {
            let places = by_file.remove(file.as_str());
            let is_root = is_root(file);
            if places.is_none() && !is_root {
                continue;
            }
            let path = root.join(file);
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("cannot read {}", path.display()))?;
            let sites = match places {
                Some(places) => sites(file, &text, places)?,
                None => Vec::new(),
            };
            let source = Source {
                text,
                root: is_root,
                sites,
            };
            sources.insert(file.clone(), source);
        }
        let count = mutants.len();
        Ok(Self { count, sources })
    }

    /// The numbers of the mutants that are in the build, from 1.
    pub fn embedded(&self) -> BTreeSet<usize> {
        let sites = self.sources.values().flat_map(|source| &source.sites);
        sites.map(|site| site.mutant).collect()
    }

    /// The files to put in the project's place, with the switches in them.
    pub fn files(&self) -> Vec<(String, String)> {
        let socket = mutfork_guest::HOOK_SOCKET;
        let runtime = format!(
            "{RUNTIME}\nconst COUNT: usize = {};\nconst SOCKET: &str = {socket:?};\n",
            self.count
        );
        let switched = self.sources.iter().map(|(file, source)| {
            let mut text = switched(&source.text, &source.sites);
            if source.root {
                let up = "../".repeat(file.matches('/').count());
                text.push_str(&format!(
                    "\n#[path = \"{up}{RUNTIME_FILE}\"]\nmod __mutfork;\n"
                ));
            }
            (file.clone(), text)
        });
        switched
            .chain([(RUNTIME_FILE.to_owned(), runtime)])
            .collect()
    }

    /// The same files as the project has them.
    pub fn originals(&self) -> impl Iterator<Item = (&str, &str)> {
        let sources = self.sources.iter();
        sources.map(|(file, source)| (file.as_str(), source.text.as_str()))
    }

    /// Takes these mutants out of the build.
    pub fn leave_out(&mut self, mutants: &BTreeSet<usize>) {
        for source in self.sources.values_mut() {
            source.sites.retain(|site| !mutants.contains(&site.mutant));
        }
    }

    /// The mutants that a failed build is about, from what the compiler said of
    /// lines. All of them when it does not say: then the build tells nothing.
    pub fn blamed(&self, output: &str) -> BTreeSet<usize> {
        let mut blamed = BTreeSet::new();
        for (file, line) in blamed_lines(output) {
            let sites = self.sources.get(file).into_iter();
            let sites = sites.flat_map(|source| &source.sites);
            let here = sites.filter(|site| site.lines.contains(&line));
            blamed.extend(here.map(|site| site.mutant));
        }
        if blamed.is_empty() {
            return self.embedded();
        }
        blamed
    }
}

/// Whether cargo takes this file for the start of a crate, by its place.
// shortcut: a `path` in Cargo.toml is not read; without the runtime such a crate
// does not build, and all of its mutants are tried one build at a time.
fn is_root(file: &str) -> bool {
    let parts: Vec<&str> = file.split('/').collect();
    match parts[..] {
        [.., "src", "lib.rs" | "main.rs"] => true,
        [.., "src", "bin", name] => name.ends_with(".rs"),
        [.., "src", "bin", _, "main.rs"] => true,
        _ => false,
    }
}

/// The lines that rustc's errors, but not its warnings, point at.
fn blamed_lines(output: &str) -> Vec<(&str, usize)> {
    let mut blamed = Vec::new();
    let mut in_error = false;
    let mut file = "";
    for line in output.lines() {
        let start = line.trim_start();
        if line.starts_with("error") {
            in_error = true;
        } else if line.starts_with("warning") || line.is_empty() {
            in_error = false;
        }
        if !in_error {
            continue;
        }
        // `--> src/lib.rs:35:5`, or `::: src/lib.rs:35:5` for one more file.
        let place = start.strip_prefix("--> ").or(start.strip_prefix("::: "));
        if let Some(place) = place {
            let mut parts = place.rsplitn(3, ':').skip(1);
            let number = parts.next().and_then(|line| line.parse().ok());
            if let (Some(number), Some(path)) = (number, parts.next()) {
                file = path;
                blamed.push((file, number));
            }
        // `35 |     the line itself`, in the file named last.
        } else if let Some((number, _)) = start.split_once(" |")
            && let Ok(number) = number.trim().parse()
        {
            blamed.push((file, number));
        }
    }
    blamed
}

/// The text with every site's switch in it.
fn switched(text: &str, sites: &[Site]) -> String {
    // What is inserted at one place goes in this order: the ends of what stops
    // there, the inner ones first, and then the starts, the outer ones first.
    let mut edits: Vec<(usize, i8, isize, Range<usize>, &str)> = Vec::new();
    for site in sites {
        let Range { start, end } = site.whole;
        let length = isize::try_from(end - start).expect("no file is that long");
        edits.push((end, 0, length, end..end, ")"));
        edits.push((start, 1, -length, start..start, &site.open));
        let operator = site.operator.clone();
        edits.push((operator.start, 2, 0, operator, &site.between));
    }
    edits.sort_by_key(|(at, order, length, ..)| (*at, *order, *length));
    let mut switched = String::with_capacity(text.len() * 2);
    let mut done = 0;
    for (_, _, _, range, inserted) in edits {
        switched.push_str(&text[done..range.start]);
        switched.push_str(inserted);
        done = range.end;
    }
    switched.push_str(&text[done..]);
    switched
}

fn sites(file: &str, text: &str, places: BTreeMap<usize, usize>) -> Result<Vec<Site>> {
    let parsed = syn::parse_file(text).with_context(|| format!("cannot parse {file}"))?;
    let mut finder = Finder {
        places,
        sites: Vec::new(),
    };
    finder.visit_file(&parsed);
    Ok(finder.sites)
}

/// Finds the expressions of the mutants, but not in what is worked out while
/// compiling, where nothing can be switched later.
struct Finder {
    /// The mutant at each byte of the file where an operator starts.
    places: BTreeMap<usize, usize>,
    sites: Vec<Site>,
}

impl Finder {
    /// Notes the site of the operator, if it is one of the mutants'.
    fn add(
        &mut self,
        operator: Range<usize>,
        whole: Range<usize>,
        lines: RangeInclusive<usize>,
        kind: &str,
        between: String,
    ) {
        let Some(mutant) = self.places.get(&operator.start).copied() else {
            return;
        };
        self.sites.push(Site {
            mutant,
            lines,
            open: format!("crate::__mutfork::{kind}!({mutant}, "),
            operator,
            between,
            whole,
        });
    }

    fn function(&mut self, signature: &Signature, body: &Block) {
        if signature.constness.is_none() {
            self.visit_block(body);
        }
    }
}

/// How an operator is switched, and what with.
fn switch(op: &BinOp) -> Option<(&'static str, &'static str, &'static str)> {
    use BinOp::{
        Add, AddAssign, And, Div, DivAssign, Eq, Ge, Gt, Le, Lt, Mul, MulAssign, Ne, Or, Rem, Sub,
        SubAssign,
    };
    let kind = match op {
        Eq(_) | Ne(_) | Lt(_) | Le(_) | Gt(_) | Ge(_) => "compare",
        Add(_) | Sub(_) | Mul(_) | Div(_) | Rem(_) => "compute",
        AddAssign(_) | SubAssign(_) | MulAssign(_) | DivAssign(_) => "assign",
        And(_) | Or(_) => "decide",
        _ => return None,
    };
    let (original, replacement) = mutate::swapped(op)?;
    Some((kind, original, replacement))
}

/// Whether this is `let P = e`, or a chain with one: no operator of such a chain
/// can be moved into a macro.
fn has_let(expr: &Expr) -> bool {
    match expr {
        Expr::Let(_) => true,
        Expr::Binary(ExprBinary {
            left,
            op: BinOp::And(_),
            right,
            ..
        }) => has_let(left) || has_let(right),
        _ => false,
    }
}

impl<'ast> Visit<'ast> for Finder {
    fn visit_expr_binary(&mut self, node: &'ast ExprBinary) {
        let (left, right) = (node.left.span(), node.right.span());
        let chain = has_let(&node.left) || has_let(&node.right);
        if let Some((kind, original, replacement)) = switch(&node.op).filter(|_| !chain) {
            let operator = node.op.span().byte_range();
            let whole = left.byte_range().start..right.byte_range().end;
            let lines = left.start().line..=right.end().line;
            let between = format!(", {original} {replacement},");
            self.add(operator, whole, lines, kind, between);
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_unary(&mut self, node: &'ast ExprUnary) {
        if let UnOp::Not(not) = &node.op {
            let operand = node.expr.span();
            let operator = not.span().byte_range();
            let whole = operator.start..operand.byte_range().end;
            let lines = not.span().start().line..=operand.end().line;
            self.add(operator, whole, lines, "negate", String::new());
        }
        visit::visit_expr_unary(self, node);
    }

    fn visit_expr_lit(&mut self, node: &'ast ExprLit) {
        if let Lit::Bool(literal) = &node.lit {
            let span = literal.span();
            let lines = span.start().line..=span.end().line;
            let between = format!("{} {}", literal.value, !literal.value);
            self.add(
                span.byte_range(),
                span.byte_range(),
                lines,
                "literal",
                between,
            );
        }
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        self.function(&node.sig, &node.block);
    }

    fn visit_impl_item_fn(&mut self, node: &'ast ImplItemFn) {
        self.function(&node.sig, &node.block);
    }

    fn visit_trait_item_fn(&mut self, node: &'ast TraitItemFn) {
        if let Some(body) = &node.default {
            self.function(&node.sig, body);
        }
    }

    fn visit_expr_repeat(&mut self, node: &'ast ExprRepeat) {
        self.visit_expr(&node.expr);
    }

    fn visit_expr_const(&mut self, _: &'ast ExprConst) {}
    fn visit_item_const(&mut self, _: &'ast ItemConst) {}
    fn visit_item_static(&mut self, _: &'ast ItemStatic) {}
    fn visit_impl_item_const(&mut self, _: &'ast ImplItemConst) {}
    fn visit_trait_item_const(&mut self, _: &'ast TraitItemConst) {}
    fn visit_type_array(&mut self, _: &'ast TypeArray) {}
    fn visit_variant(&mut self, _: &'ast Variant) {}

    fn visit_generic_argument(&mut self, node: &'ast GenericArgument) {
        if !matches!(node, GenericArgument::Const(_)) {
            visit::visit_generic_argument(self, node);
        }
    }
}
