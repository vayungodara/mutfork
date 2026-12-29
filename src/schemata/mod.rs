//! Puts all mutants of a project into one build, each behind a switch.
//!
//! `a < b` becomes `crate::__mutfork::compare!(7, a, < <=, b)`: the text of the
//! operands stays as it is, on the lines it was on, so what the compiler says of
//! a line is about that line of the project. Mutant 7 is the seventh that
//! [`Project::read`] found, counted from 1.

use std::collections::{BTreeMap, BTreeSet};
use std::mem::{self, Discriminant, discriminant};
use std::num::NonZero;
use std::ops::{Range, RangeInclusive};
use std::thread;

use anyhow::{Context, Result};
use proc_macro2::{Span, TokenStream};
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Arm, BinOp, Block, Expr, ExprBinary, ExprConst, ExprField, ExprIndex, ExprLet, ExprLit,
    ExprMatch, ExprMethodCall, ExprRawAddr, ExprReference, ExprRepeat, ExprUnary, GenericArgument,
    ImplItemConst, ImplItemFn, ItemConst, ItemFn, ItemStatic, Lit, Local, Pat, Signature, Stmt,
    TraitItemConst, TraitItemFn, TypeArray, UnOp, Variant,
};

use crate::mutate::{self, Mutant};
use crate::project::Project;
use crate::runner::in_parallel;

const RUNTIME: &str = include_str!("runtime.rs");
/// Where the runtime goes in the project. No file is made beside the project's
/// own, where cargo might take it for a program.
const RUNTIME_FILE: &str = ".mutfork/runtime.rs";

/// The mutants of one file with their numbers, by the byte that each starts at.
type Places<'a> = BTreeMap<usize, (usize, &'a Mutant)>;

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
    close: String,
    /// The whole expression, operands and all.
    whole: Range<usize>,
}

impl Schemata {
    /// Finds which mutants can be switched.
    ///
    /// # Errors
    ///
    /// Fails when a file cannot be parsed.
    pub fn new(project: &Project) -> Result<Self> {
        let mutants = &project.mutants;
        let mut by_file: BTreeMap<&str, Places> = BTreeMap::new();
        for (index, mutant) in mutants.iter().enumerate() {
            let places = by_file.entry(&mutant.file).or_default();
            places.insert(mutant.offset(), (index + 1, mutant));
        }
        let mut sources = BTreeMap::new();
        for (file, text) in &project.sources {
            let places = by_file.remove(file.as_str());
            let is_root = is_root(file);
            if places.is_none() && !is_root {
                continue;
            }
            let sites = match places {
                Some(places) => sites(file, text, places)?,
                None => Vec::new(),
            };
            let source = Source {
                text: text.clone(),
                root: is_root,
                sites,
            };
            sources.insert(file.clone(), source);
        }
        // The runtime needs `std`, and so do all files of a crate that has it.
        let without: Vec<String> = sources
            .iter()
            .filter(|(_, source)| source.root && has_no_std(&source.text))
            .map(|(file, _)| crate_dir(file).to_owned())
            .collect();
        for (file, source) in &mut sources {
            if without.iter().any(|dir| file.starts_with(dir)) {
                source.sites.clear();
            }
        }
        let count = mutants.len();
        Ok(Self { count, sources })
    }

    /// The numbers of the mutants that are in the build, from 1.
    pub fn embedded(&self) -> BTreeSet<usize> {
        let sites = self.sources.values().flat_map(|source| &source.sites);
        sites.map(|site| site.mutant).collect()
    }

    /// The files to put in the project's place, with the switches in them. A test that
    /// gets no answer to which mutant it is writes the `cry`.
    pub fn files(&self, cry: &str) -> Vec<(String, String)> {
        let socket = mutfork_guest::HOOK_SOCKET;
        let runtime = format!(
            "{RUNTIME}\nconst COUNT: usize = {};\nconst SOCKET: &str = {socket:?};\n\
             const UNANSWERED: &str = {:?};\nconst CRY: &str = {cry:?};\n",
            self.count,
            mutfork_guest::UNANSWERED
        );
        let switched = self.sources.iter().map(|(file, source)| {
            let mut text = switched(&source.text, &source.sites);
            // A crate without a mutant stays as it is.
            if source.root && self.has_sites(crate_dir(file)) {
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

    fn has_sites(&self, dir: &str) -> bool {
        let mut inside = self
            .sources
            .iter()
            .filter(|(file, _)| file.starts_with(dir));
        inside.any(|(_, source)| !source.sites.is_empty())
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
        for (file, line) in blamed_lines(&uncoloured(output)) {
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

/// The directory that all of a crate's modules are in, from the file it starts in.
/// The programs beside a library count as one crate with it.
fn crate_dir(root: &str) -> &str {
    let end = root.rfind("src/").map_or(0, |at| at + "src/".len());
    &root[..end]
}

/// Whether the crate does without `std`, be it only in some builds.
// shortcut: an attribute over several lines is not seen. Then nothing of the crate
// builds with the runtime, and all mutants are tried one build at a time.
fn has_no_std(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim_start);
    lines.any(|line| line.starts_with("#![") && line.contains("no_std"))
}

/// The text without what makes a terminal show it in colours, which cargo adds when
/// `CARGO_TERM_COLOR` says so.
fn uncoloured(text: &str) -> String {
    let mut parts = text.split("\x1b[");
    let mut plain = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part.find(|c: char| ('@'..='~').contains(&c));
        plain.push_str(end.map_or("", |end| &part[end + 1..]));
    }
    plain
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
        edits.push((end, 0, length, end..end, &site.close));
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

fn sites(file: &str, text: &str, mut places: Places) -> Result<Vec<Site>> {
    let parsed = syn::parse_file(text).with_context(|| format!("cannot parse {file}"))?;
    // shortcut: the file is read twice more for each of its mutants, which only shows
    // with thousands of them in one file.
    let mutants: Vec<&Mutant> = places.values().map(|(_, mutant)| *mutant).collect();
    let workers = thread::available_parallelism().map_or(1, NonZero::get);
    // Off this thread, which would keep all the texts for the sake of their spans.
    let kept = in_parallel(workers, mutants.len(), |index| {
        Ok(is_switch(mutants[index]))
    })?;
    let mut kept = kept.into_iter();
    places.retain(|_, _| kept.next().unwrap_or_default());
    let mut finder = Finder {
        places,
        standing_alone: BTreeSet::new(),
        places_kept: BTreeSet::new(),
        sites: Vec::new(),
    };
    finder.visit_file(&parsed);
    Ok(finder.sites)
}

/// Whether the change leaves all other expressions what they were, as a switch does.
/// `a && b && c` with `||` first is `a || (b && c)`, `x as u32 <= y` with `<` compares
/// nothing, and `a**b` with `/` starts a comment.
fn is_switch(mutant: &Mutant) -> bool {
    let text = mutant.mutated();
    let at = mutant.offset();
    // One token to the compiler, though not to syn.
    let starts_arrow = |at: &usize| text.as_bytes()[*at..].starts_with(b"<-");
    if [at.saturating_sub(1), at].iter().any(starts_arrow) {
        return false;
    }
    let (old, new) = (mutant.original.len(), mutant.replacement.len());
    let moved = |place: usize| if place > at { place + new - old } else { place };
    let switched = Shape::of(mutant.source(), Some(at));
    let (Ok(switched), Ok(mutated)) = (switched, Shape::of(&text, None)) else {
        return false;
    };
    let switched = switched.found.into_iter();
    switched
        .map(|(kind, start, end)| (kind, moved(start), moved(end)))
        .eq(mutated.found)
}

/// Every expression of a file: its kind, and where it starts and ends. Of `a && b && c`
/// only the whole is one: it asks the same in whichever order it is put together.
#[derive(Default)]
struct Shape {
    found: Vec<(Discriminant<Expr>, usize, usize)>,
    /// Where an operator is taken for what its mutant has there.
    changed: Option<usize>,
    /// The operator that the next expression is an operand of, if that is `&&` or `||`.
    within: Option<Logic>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Logic {
    And,
    Or,
}

impl Shape {
    fn of(text: &str, changed: Option<usize>) -> syn::Result<Self> {
        let mut shape = Self {
            changed,
            ..Self::default()
        };
        shape.visit_file(&syn::parse_file(text)?);
        Ok(shape)
    }
}

impl<'ast> Visit<'ast> for Shape {
    fn visit_expr(&mut self, node: &'ast Expr) {
        let is_changed = |op: Span| self.changed == Some(op.byte_range().start);
        let logic = match node {
            Expr::Binary(ExprBinary { op, .. }) => match (op, is_changed(op.span())) {
                (BinOp::And(_), false) | (BinOp::Or(_), true) => Some(Logic::And),
                (BinOp::Or(_), false) | (BinOp::And(_), true) => Some(Logic::Or),
                _ => None,
            },
            _ => None,
        };
        // Without its `!`, only the operand is left of `!a`.
        let is_gone = matches!(node, Expr::Unary(not) if is_changed(not.op.span()));
        let is_part = logic.is_some() && logic == self.within;
        if !is_gone && !is_part {
            let Range { start, end } = node.span().byte_range();
            self.found.push((discriminant(node), start, end));
        }
        let outer = mem::replace(&mut self.within, logic);
        visit::visit_expr(self, node);
        self.within = outer;
    }
}

/// Finds the expressions of the mutants, but not in what is worked out while
/// compiling, where nothing can be switched later.
struct Finder<'a> {
    places: Places<'a>,
    /// Where the operators are that a whole statement or arm is for.
    standing_alone: BTreeSet<usize>,
    /// Where each `!` is without which something else would be borrowed: `&mut !a` is of
    /// a new value, and `&mut a` is not.
    places_kept: BTreeSet<usize>,
    sites: Vec<Site>,
}

impl Finder<'_> {
    /// Notes the site of the operator, if it is one of the mutants'.
    fn add(
        &mut self,
        operator: Range<usize>,
        whole: Range<usize>,
        lines: RangeInclusive<usize>,
        kind: &str,
        between: String,
    ) {
        let Some(&(number, mutant)) = self.places.get(&operator.start) else {
            return;
        };
        let close = match kind {
            "compute" | "compute_plain" | "negate" => match alone(mutant, &whole) {
                Some(text) => format!(", {text})"),
                None => return,
            },
            _ => ")".to_owned(),
        };
        self.sites.push(Site {
            mutant: number,
            lines,
            open: format!("crate::__mutfork::{kind}!({number}, "),
            operator,
            between,
            close,
            whole,
        });
    }

    /// Notes that this expression is used where it is, if it is one.
    fn keep_place(&mut self, mut expr: &Expr) {
        while let Expr::Paren(inner) = expr {
            expr = &inner.expr;
        }
        if let Expr::Unary(ExprUnary {
            op: UnOp::Not(not), ..
        }) = expr
        {
            self.places_kept.insert(not.span().byte_range().start);
        }
    }

    fn function(&mut self, signature: &Signature, body: &Block) {
        if signature.constness.is_none() {
            self.visit_block(body);
        }
    }
}

/// What the mutant has in the place of this expression, on one line so that all others
/// keep their numbers. `None` if it cannot be on one.
fn alone(mutant: &Mutant, whole: &Range<usize>) -> Option<String> {
    let end = whole.end + mutant.replacement.len() - mutant.original.len();
    let tokens: TokenStream = mutant.mutated()[whole.start..end].parse().ok()?;
    let text = tokens.to_string();
    (!text.contains('\n')).then_some(text)
}

/// Whether nothing that this makes on its way has to stay for longer than it takes.
fn is_plain(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(_) | Expr::Path(_) => true,
        Expr::Paren(inner) => is_plain(&inner.expr),
        Expr::Unary(inner) => is_plain(&inner.expr),
        Expr::Cast(inner) => is_plain(&inner.expr),
        Expr::Field(inner) => is_plain(&inner.base),
        Expr::Index(inner) => is_plain(&inner.expr) && is_plain(&inner.index),
        Expr::Binary(inner) => is_plain(&inner.left) && is_plain(&inner.right),
        _ => false,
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

impl<'ast> Visit<'ast> for Finder<'_> {
    fn visit_expr_binary(&mut self, node: &'ast ExprBinary) {
        let (left, right) = (node.left.span(), node.right.span());
        let chain = has_let(&node.left) || has_let(&node.right);
        let operator = node.op.span().byte_range();
        let kind = switch(&node.op).filter(|(kind, ..)| match *kind {
            // Within more than itself, it has to keep what its right side borrows for
            // longer than an `if` does.
            "assign" => self.standing_alone.contains(&operator.start),
            _ => !chain,
        });
        if let Some((kind, original, replacement)) = kind {
            let whole = left.byte_range().start..right.byte_range().end;
            let lines = left.start().line..=right.end().line;
            let between = format!(", {original} {replacement},");
            let kind = match kind {
                "compute" if is_plain(&node.left) && is_plain(&node.right) => "compute_plain",
                _ => kind,
            };
            self.add(operator, whole, lines, kind, between);
        }
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_unary(&mut self, node: &'ast ExprUnary) {
        if let UnOp::Not(not) = &node.op
            && !self.places_kept.contains(&not.span().byte_range().start)
        {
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

    fn visit_expr_reference(&mut self, node: &'ast ExprReference) {
        self.keep_place(&node.expr);
        visit::visit_expr_reference(self, node);
    }

    fn visit_expr_raw_addr(&mut self, node: &'ast ExprRawAddr) {
        self.keep_place(&node.expr);
        visit::visit_expr_raw_addr(self, node);
    }

    // Whether a method borrows it is not to be seen here, nor whether a pattern does.
    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        self.keep_place(&node.receiver);
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_field(&mut self, node: &'ast ExprField) {
        self.keep_place(&node.base);
        visit::visit_expr_field(self, node);
    }

    fn visit_expr_index(&mut self, node: &'ast ExprIndex) {
        self.keep_place(&node.expr);
        visit::visit_expr_index(self, node);
    }

    fn visit_expr_match(&mut self, node: &'ast ExprMatch) {
        self.keep_place(&node.expr);
        visit::visit_expr_match(self, node);
    }

    fn visit_expr_let(&mut self, node: &'ast ExprLet) {
        self.keep_place(&node.expr);
        visit::visit_expr_let(self, node);
    }

    fn visit_local(&mut self, node: &'ast Local) {
        let pattern = match &node.pat {
            Pat::Type(typed) => &*typed.pat,
            pattern => pattern,
        };
        if let Some(init) = &node.init
            && !matches!(pattern, Pat::Ident(name) if name.by_ref.is_none())
        {
            self.keep_place(&init.expr);
        }
        visit::visit_local(self, node);
    }

    fn visit_stmt(&mut self, node: &'ast Stmt) {
        if let Stmt::Expr(Expr::Binary(alone), Some(_)) = node {
            self.standing_alone
                .insert(alone.op.span().byte_range().start);
        }
        visit::visit_stmt(self, node);
    }

    fn visit_arm(&mut self, node: &'ast Arm) {
        if let Expr::Binary(alone) = &*node.body {
            self.standing_alone
                .insert(alone.op.span().byte_range().start);
        }
        visit::visit_arm(self, node);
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

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use super::*;

    /// The numbers of the mutants that get a switch.
    fn switchable(text: &str, mutants: &[Mutant]) -> BTreeSet<usize> {
        let places = mutants.iter().enumerate();
        let places = places.map(|(index, mutant)| (mutant.offset(), (index + 1, mutant)));
        let sites = sites("src/lib.rs", text, places.collect()).unwrap();
        sites.iter().map(|site| site.mutant).collect()
    }

    /// Those that would be another program than their own text, or no program.
    #[test]
    fn a_mutant_that_a_switch_cannot_be_is_built_alone() {
        let alone = |body: &str| {
            let text = format!("fn f() {{ {body} }}");
            let mutants = mutate::find("src/lib.rs", &text).unwrap();
            let switched = switchable(&text, &mutants);
            mutants.len() - switched.len()
        };
        for (body, count) in [
            ("a**b;", 1),
            ("a * *b;", 0),
            ("a as u32 <= b;", 1),
            ("(a as u32) <= b;", 0),
            ("a<=-1;", 1),
            ("a <= -1;", 0),
            ("if!a {}", 1),
            ("if !a {}", 0),
            ("a&!&b;", 1),
            ("!!a;", 0),
            ("!a == b;", 0),
            ("a += 1;", 0),
            ("match a { _ => a += 1, }", 0),
            ("b = (a += 1, 2);", 1),
            ("let b = &mut !(a);", 1),
            ("let b = &(a, !b);", 0),
            ("(!a).then(b);", 1),
            ("match !a { _ => {} }", 1),
            ("let ref b = !a;", 1),
            ("let b: bool = !a;", 0),
            ("a + \"1\n\";", 1),
        ] {
            assert_eq!(alone(body), count, "{body}");
        }
    }

    /// What an expression of `&&`, `||` and names comes to, and the names it asked.
    fn decide(expr: &Expr, switched: Option<usize>, values: u32) -> (bool, String) {
        match expr {
            Expr::Path(path) => {
                let name = path.path.get_ident().unwrap().to_string();
                let bit = name.bytes().next().unwrap() - b'a';
                (values >> bit & 1 == 1, name)
            }
            Expr::Binary(ExprBinary {
                left, op, right, ..
            }) => {
                let here = switched == Some(op.span().byte_range().start);
                let is_and = matches!(op, BinOp::And(_)) != here;
                let (value, mut asked) = decide(left, switched, values);
                if value != is_and {
                    return (value, asked);
                }
                let (value, more) = decide(right, switched, values);
                asked.push_str(&more);
                (value, asked)
            }
            _ => panic!("no such expression here"),
        }
    }

    /// All chains of three and four operands, each mutant, all values.
    #[test]
    fn a_switched_chain_is_the_mutant_that_the_text_is() {
        let parsed = |text: &str| syn::parse_str::<Expr>(text).unwrap();
        for (operators, which) in (2..=3).flat_map(|n| (0..1 << n).map(move |which| (n, which))) {
            let mut chain = "a".to_owned();
            for index in 0..operators {
                let operator = if which >> index & 1 == 1 { "&&" } else { "||" };
                chain.push_str(&format!(" {operator} {}", char::from(b'b' + index)));
            }
            let head = "fn f() -> bool { ";
            let text = format!("{head}{chain} }}");
            let mutants = mutate::find("src/lib.rs", &text).unwrap();
            let sites = switchable(&text, &mutants);
            for (index, mutant) in mutants.iter().enumerate() {
                let mutated = mutant.mutated();
                let mutated = &mutated[head.len()..mutated.len() - 2];
                let at = mutant.offset() - head.len();
                let same = (0..16).all(|values| {
                    decide(&parsed(&chain), Some(at), values)
                        == decide(&parsed(mutated), None, values)
                });
                assert_eq!(sites.contains(&(index + 1)), same, "{chain} as {mutated}");
            }
        }
    }

    #[test]
    fn colours_do_not_hide_which_line_an_error_is_about() {
        let output = "\x1b[0m\x1b[1m\x1b[38;5;9merror[E0600]\x1b[0m: no\n   \
                      \x1b[1m\x1b[94m--> \x1b[0msrc/lib.rs:35:5\n";
        assert_eq!(blamed_lines(output), []);
        assert_eq!(blamed_lines(&uncoloured(output)), [("src/lib.rs", 35)]);
    }

    #[test]
    fn a_crate_has_the_modules_beside_the_file_it_starts_in() {
        assert_eq!(crate_dir("src/lib.rs"), "src/");
        assert_eq!(crate_dir("crates/a/src/bin/b/main.rs"), "crates/a/src/");
        assert!(has_no_std("//! It.\n#![cfg_attr(not(test), no_std)]\n"));
        assert!(!has_no_std("// no_std is not for us\n"));
    }
}
