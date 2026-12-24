//! Rust to Blood translation for the regular subset the Zelda runtime uses.
//! A function with a construct outside that subset is reported and left out.
use proc_macro2::TokenStream;
use quote::ToTokens;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{Expr, Pat, Token, Type};

type R<T> = Result<T, String>;
fn no<T>(why: &str, t: &impl ToTokens) -> R<T> {
    let s = t.to_token_stream().to_string();
    Err(format!(
        "{why}: {}",
        s.chars().take(110).collect::<String>()
    ))
}
fn shout(n: &str) -> String {
    let c: Vec<char> = n.chars().collect();
    let mut o = String::new();
    // Same two substitutions as tools/gen_blood_spirv.py.
    for i in 0..c.len() {
        if i > 0 && c[i].is_ascii_uppercase() && c[i - 1].is_ascii_lowercase() {
            o.push('_');
        } else if i > 0
            && i + 1 < c.len()
            && c[i].is_ascii_uppercase()
            && c[i + 1].is_ascii_lowercase()
            && c[i - 1].is_ascii_uppercase()
        {
            o.push('_');
        }
        o.push(c[i]);
    }
    o.to_uppercase()
}
const SPV: &[(&str, &str)] = &[
    ("Capability", "CAP"),
    ("Decoration", "DEC"),
    ("BuiltIn", "BUILTIN"),
    ("ExecutionMode", "MODE"),
    ("ExecutionModel", "MODEL"),
    ("StorageClass", "STORAGE"),
    ("Dim", "DIM"),
    ("ImageFormat", "FORMAT"),
    ("GroupOperation", "GROUP"),
    ("FunctionControl", "CONTROL"),
];
fn spv(k: &str) -> Option<&'static str> {
    SPV.iter().find(|x| x.0 == k).map(|x| x.1)
}

#[derive(Default)]
struct Cx {
    fallible: BTreeSet<String>,
    enums: BTreeSet<String>,
    /// (enum, variant) to the Blood field name of its single tuple payload
    tuple: HashMap<(String, String), Vec<String>>,
    me: String,
    ty: String,
    fails: bool,
    ind: usize,
    subst: HashMap<String, String>,
    /// names declared by more than one module, and the current module
    clash: BTreeSet<String>,
    module: String,
    option_fn: bool,
    /// local name to Blood type, for lifting helper closures
    types: HashMap<String, String>,
    lifted: Vec<String>,
    closures: HashMap<String, (String, Vec<String>, bool)>,
    fname: String,
    tmp: usize,
}
struct SpvArgs {
    module: Expr,
    op: syn::Ident,
    ty: Expr,
    rest: Vec<(Option<String>, Expr)>,
}
impl Parse for SpvArgs {
    fn parse(i: ParseStream) -> syn::Result<Self> {
        let module = i.parse()?;
        i.parse::<Token![,]>()?;
        let op = i.parse()?;
        i.parse::<Token![,]>()?;
        let ty = i.parse()?;
        let mut rest = vec![];
        while !i.is_empty() {
            i.parse::<Token![,]>()?;
            if i.is_empty() {
                break;
            }
            let name = if i.peek(syn::Ident) && i.peek2(Token![:]) && !i.peek2(Token![::]) {
                let n: syn::Ident = i.parse()?;
                i.parse::<Token![:]>()?;
                Some(n.to_string())
            } else {
                None
            };
            rest.push((name, i.parse()?));
        }
        Ok(Self {
            module,
            op,
            ty,
            rest,
        })
    }
}
struct Matches {
    e: Expr,
    p: Pat,
    g: Option<Expr>,
}
impl Parse for Matches {
    fn parse(i: ParseStream) -> syn::Result<Self> {
        let e = i.parse()?;
        i.parse::<Token![,]>()?;
        let p = Pat::parse_multi_with_leading_vert(i)?;
        let g = if i.peek(Token![if]) {
            i.parse::<Token![if]>()?;
            Some(i.parse()?)
        } else {
            None
        };
        let _ = i.parse::<Option<Token![,]>>()?;
        Ok(Self { e, p, g })
    }
}
fn last(p: &syn::Path) -> String {
    p.segments.last().unwrap().ident.to_string()
}
fn owner(p: &syn::Path) -> Option<String> {
    let n = p.segments.len();
    (n > 1).then(|| p.segments[n - 2].ident.to_string())
}
fn strip(e: &Expr) -> &Expr {
    match e {
        Expr::Reference(r) => strip(&r.expr),
        Expr::Paren(p) => strip(&p.expr),
        Expr::Group(g) => strip(&g.expr),
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Deref(_)) => strip(&u.expr),
        _ => e,
    }
}

impl Cx {
    /// Rust modules may reuse a name; Blood has one namespace per package.
    fn unique(&self, module: Option<&str>, n: &str) -> String {
        if !self.clash.contains(n) {
            return n.to_string();
        }
        let m = match module {
            Some("super" | "self") | None => self.module.as_str(),
            Some(m) => m,
        };
        if n.chars().next().unwrap().is_uppercase() {
            let c: String = m
                .split('_')
                .map(|w| {
                    let mut c = w.chars();
                    c.next()
                        .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
                        .unwrap_or_default()
                })
                .collect();
            format!("{c}{n}")
        } else {
            format!("{m}_{n}")
        }
    }
    fn guess(&self, e: &Expr) -> String {
        match strip(e) {
            Expr::Binary(b) => {
                use syn::BinOp::*;
                if matches!(
                    b.op,
                    And(_) | Or(_) | Eq(_) | Ne(_) | Lt(_) | Le(_) | Gt(_) | Ge(_)
                ) {
                    "bool".into()
                } else {
                    self.guess(&b.left)
                }
            }
            Expr::Macro(m) if last(&m.mac.path) == "matches" => "bool".into(),
            Expr::Unary(u) => self.guess(&u.expr),
            Expr::Lit(l) => match &l.lit {
                syn::Lit::Bool(_) => "bool".into(),
                _ => "u32".into(),
            },
            Expr::Cast(c) => self.typ(&c.ty).unwrap_or("u32".into()),
            Expr::Path(p) => self
                .types
                .get(&last(&p.path))
                .cloned()
                .unwrap_or("u32".into()),
            Expr::If(i) => match i.then_branch.stmts.last() {
                Some(syn::Stmt::Expr(e, None)) => self.guess(e),
                _ => "u32".into(),
            },
            Expr::Call(c) if c.func.to_token_stream().to_string().starts_with("usize") => {
                "u64".into()
            }
            Expr::MethodCall(m) => match m.method.to_string().as_str() {
                "is_some" | "is_none" | "is_some_and" | "any" | "all" | "contains"
                | "is_always" | "is_empty" => "bool".into(),
                "len" => "u64".into(),
                _ => "u32".into(),
            },
            _ => "u32".into(),
        }
    }
    /// A helper closure becomes a function taking its captures as parameters.
    fn lift(&mut self, n: &str, c: &syn::ExprClosure) -> R<()> {
        let text = c.body.to_token_stream().to_string();
        let words: BTreeSet<&str> = text
            .split(|x: char| !(x.is_alphanumeric() || x == '_'))
            .collect();
        let mut own = vec![];
        let mut pars = vec![];
        let mut me = None;
        for p in &c.inputs {
            let (p, t) = match p {
                Pat::Type(t) => (&*t.pat, Some(&*t.ty)),
                p => (p, None),
            };
            let Pat::Ident(i) = p else {
                return no("closure parameter", p);
            };
            let k = i.ident.to_string();
            match t {
                Some(Type::Reference(r))
                    if r.mutability.is_some() && r.elem.to_token_stream().to_string() == "Self" =>
                {
                    me = Some(k.clone());
                    pars.push(format!("mut {}: {}", self.me, self.ty));
                }
                Some(Type::Reference(r)) if r.mutability.is_some() => {
                    pars.push(format!("mut {}: {}", name(&k), self.typ(&r.elem)?))
                }
                Some(t) => pars.push(format!("{}: {}", name(&k), self.typ(t)?)),
                None => pars.push(format!("{}: u32", name(&k))),
            }
            own.push(k);
        }
        let uses_self = me.is_none() && words.contains("self");
        if uses_self {
            pars.insert(0, format!("mut {}: {}", self.me, self.ty));
        }
        let mut caps: Vec<String> = self
            .types
            .keys()
            .filter(|k| words.contains(k.as_str()) && !own.contains(k) && **k != self.me)
            .cloned()
            .collect();
        caps.sort();
        for k in &caps {
            pars.push(format!("{}: {}", name(k), self.types[k]));
        }
        let ret = match &c.output {
            syn::ReturnType::Type(_, t) => Some(self.typ(t)?),
            _ => match &*c.body {
                Expr::Block(b)
                    if !matches!(b.block.stmts.last(), Some(syn::Stmt::Expr(_, None))) =>
                {
                    None
                }
                b => Some(self.guess(b)),
            },
        };
        let (f, i) = (self.fails, self.ind);
        self.fails = false;
        self.ind = 0;
        if let Some(m) = &me {
            self.subst.insert(m.clone(), self.me.clone());
        }
        let b = match &*c.body {
            Expr::Block(b) => self.block(&b.block),
            b => {
                self.ind = 1;
                self.expr(b).map(|x| format!("{{\n    {x}\n}}"))
            }
        };
        self.fails = f;
        self.ind = i;
        if let Some(m) = &me {
            self.subst.remove(m);
        }
        let full = format!("{}_{n}", self.fname);
        self.lifted.push(format!(
            "fn {full}({}){} {}",
            pars.join(", "),
            ret.map(|r| format!(" -> {r}")).unwrap_or_default(),
            b?
        ));
        self.closures.insert(n.to_string(), (full, caps, uses_self));
        Ok(())
    }
    fn pad(&self) -> String {
        "    ".repeat(self.ind)
    }
    fn typ(&self, t: &Type) -> R<String> {
        Ok(match t {
            Type::Reference(r) => self.typ(&r.elem)?,
            Type::Paren(p) => self.typ(&p.elem)?,
            Type::Slice(s) => format!("[{}]", self.typ(&s.elem)?),
            Type::Array(a) => {
                let n = a.len.to_token_stream().to_string();
                let n = match n.as_str() {
                    "CBUF_COUNT" => "18".to_string(),
                    _ => n,
                };
                format!("[{}; {n}]", self.typ(&a.elem)?)
            }
            Type::Tuple(t) => format!(
                "({})",
                t.elems
                    .iter()
                    .map(|x| self.typ(x))
                    .collect::<R<Vec<_>>>()?
                    .join(", ")
            ),
            Type::Path(p) => {
                let s = p.path.segments.last().unwrap();
                let n = s.ident.to_string();
                let args: Vec<String> = match &s.arguments {
                    syn::PathArguments::AngleBracketed(a) => a
                        .args
                        .iter()
                        .filter_map(|g| {
                            if let syn::GenericArgument::Type(t) = g {
                                Some(self.typ(t))
                            } else {
                                None
                            }
                        })
                        .collect::<R<_>>()?,
                    _ => vec![],
                };
                match n.as_str() {
                    "usize" => "u64".into(),
                    "Self" => self.ty.clone(),
                    "Arc" | "Box" | "Rc" => args[0].clone(),
                    "Vec" | "Option" => format!("{n}<{}>", args.join(", ")),
                    "BTreeMap" => format!("std.BTreeMap<{}>", args.join(", ")),
                    "BTreeSet" | "HashSet" => format!("Set<{}>", args.join(", ")),
                    "Block" => "AcyclicBlock".into(),
                    "Case" => "FlowCase".into(),
                    "Plan" => "BlockPlan".into(),
                    "Token" => "SyncToken".into(),
                    "Slot" => "AttributeSlot".into(),
                    "Emitted" => "EmittedSpirv".into(),
                    "Call" => "CallInfo".into(),
                    "Flow" => "EmitFlow".into(),
                    "Edges" => "CfgEdges".into(),
                    "Info" => "MeshInfo".into(),
                    "Capability" | "Decoration" | "BuiltIn" | "StorageClass" | "Dim"
                    | "ImageFormat" | "GroupOperation" => "u32".into(),
                    _ if args.is_empty() => {
                        let o = owner(&p.path);
                        self.unique(o.as_deref(), &n)
                    }
                    _ => return no("type", t),
                }
            }
            _ => return no("type", t),
        })
    }
    fn args<'a>(&mut self, a: impl IntoIterator<Item = &'a Expr>) -> R<Vec<String>> {
        a.into_iter().map(|e| self.arg(e)).collect()
    }
    fn arg(&mut self, e: &Expr) -> R<String> {
        if let Expr::Reference(r) = e
            && r.mutability.is_some()
        {
            return Ok(format!("mut {}", self.expr(&r.expr)?));
        }
        self.expr(e)
    }
    /// Decoration::Location(x) and friends: constant plus operand list.
    fn spv_value(&mut self, e: &Expr) -> R<(String, String)> {
        match strip(e) {
            Expr::Path(p) if owner(&p.path).as_deref().and_then(spv).is_some() => {
                Ok((self.expr(e)?, "[]".into()))
            }
            Expr::Call(c) => {
                let Expr::Path(p) = &*c.func else {
                    return no("spv value", e);
                };
                let Some(k) = owner(&p.path).as_deref().and_then(spv) else {
                    return no("spv value", e);
                };
                Ok((
                    format!("{k}_{}", shout(&last(&p.path))),
                    format!("[{}]", self.args(&c.args)?.join(", ")),
                ))
            }
            _ => no("spv value", e),
        }
    }
    fn pat(&mut self, p: &Pat) -> R<String> {
        Ok(match p {
            Pat::Ident(i) => {
                let n = i.ident.to_string();
                if i.subpat.is_some() {
                    return no("subpattern", p);
                }
                if n == "None" {
                    ".None".into()
                } else {
                    name(&n)
                }
            }
            Pat::Wild(_) => "_".into(),
            Pat::Reference(r) => self.pat(&r.pat)?,
            Pat::Paren(r) => self.pat(&r.pat)?,
            Pat::Lit(l) => l.to_token_stream().to_string().replace("u32", ""),
            Pat::Or(o) => o
                .cases
                .iter()
                .map(|c| self.pat(c))
                .collect::<R<Vec<_>>>()?
                .join(" | "),
            Pat::Tuple(t) => format!(
                "({})",
                t.elems
                    .iter()
                    .map(|c| self.pat(c))
                    .collect::<R<Vec<_>>>()?
                    .join(", ")
            ),
            Pat::Type(t) => {
                if t.ty.to_token_stream().to_string().contains('_') {
                    self.pat(&t.pat)?
                } else {
                    format!("{}: {}", self.pat(&t.pat)?, self.typ(&t.ty)?)
                }
            }
            Pat::Path(x) => self.path(&x.path)?,
            Pat::Range(r) => {
                let (Some(a), Some(b)) = (&r.start, &r.end) else {
                    return no("range pattern", p);
                };
                let n = |e: &Expr| -> R<u64> {
                    if let Expr::Lit(l) = e
                        && let syn::Lit::Int(i) = &l.lit
                    {
                        i.base10_parse().map_err(|e| e.to_string())
                    } else {
                        no("range pattern", e)
                    }
                };
                let (a, b) = (
                    n(a)?,
                    n(b)? + u64::from(matches!(r.limits, syn::RangeLimits::Closed(_))),
                );
                if b - a > 64 {
                    return no("range pattern", p);
                }
                (a..b)
                    .map(|x| x.to_string())
                    .collect::<Vec<_>>()
                    .join(" | ")
            }
            Pat::TupleStruct(t) => {
                let n = last(&t.path);
                if n == "Some" || n == "Ok" {
                    return Ok(format!(".Some({})", self.pat(&t.elems[0])?));
                }
                let Some(o) = owner(&t.path) else {
                    return no("tuple pattern", p);
                };
                let Some(f) = self.tuple.get(&(o, n.clone())).cloned() else {
                    return no("tuple variant", p);
                };
                let mut v = vec![];
                for (f, q) in f.iter().zip(&t.elems) {
                    if matches!(q, Pat::Rest(_)) {
                        v.push("..".into());
                        break;
                    }
                    let q = self.pat(q)?;
                    v.push(if q == "_" {
                        "..".into()
                    } else if *f == q {
                        q
                    } else {
                        format!("{f}: {q}")
                    });
                }
                format!(".{n} {{ {} }}", v.join(", "))
            }
            Pat::Struct(s) => {
                let n = last(&s.path);
                let head = if owner(&s.path).is_some() {
                    format!(".{n}")
                } else {
                    n
                };
                let mut v = vec![];
                let mut rest = s.rest.is_some();
                for f in &s.fields {
                    let q = self.pat(&f.pat)?;
                    let m = f.member.to_token_stream().to_string();
                    if q == "_" {
                        rest = true;
                        continue;
                    }
                    v.push(if m == q { q } else { format!("{m}: {q}") });
                }
                if rest {
                    v.push("..".into());
                }
                format!("{head} {{ {} }}", v.join(", "))
            }
            _ => return no("pattern", p),
        })
    }
    fn path(&mut self, p: &syn::Path) -> R<String> {
        let n = last(p);
        if p.segments.len() == 1
            && let Some(s) = self.subst.get(&n)
        {
            return Ok(s.clone());
        }
        if p.segments.len() == 1 {
            return Ok(match n.as_str() {
                "self" => self.me.clone(),
                "None" => ".None".into(),
                _ => name(&n),
            });
        }
        let o = owner(p).unwrap();
        if let Some(k) = spv(&o) {
            return Ok(format!("{k}_{}", shout(&n)));
        }
        if matches!(
            o.as_str(),
            "u32" | "u64" | "u16" | "u8" | "i32" | "i64" | "usize"
        ) {
            return Ok(format!("std.{}.{n}", if o == "usize" { "u64" } else { &o }));
        }
        if n.chars()
            .all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit())
            && n.len() > 1
            && !self.enums.contains(&o)
        {
            return Ok(n);
        }
        if self.enums.contains(&o) || o == "Error" || (o == "Self" && self.enums.contains(&self.ty))
        {
            return Ok(format!(".{n}"));
        }
        no("path", p)
    }
    fn bare(&self, e: &Expr) -> bool {
        matches!(
            strip(e),
            Expr::Path(_)
                | Expr::Lit(_)
                | Expr::MethodCall(_)
                | Expr::Call(_)
                | Expr::Field(_)
                | Expr::Index(_)
                | Expr::Macro(_)
        )
    }
    fn operand(&mut self, e: &Expr) -> R<String> {
        let s = self.expr(e)?;
        Ok(
            if self.bare(e)
                && !s.starts_with("match ")
                && !s.starts_with("if ")
                && !s.starts_with("for ")
            {
                s
            } else if s.starts_with('(') && balanced(&s) {
                s
            } else {
                format!("({s})")
            },
        )
    }
    fn cond(&mut self, e: &Expr) -> R<String> {
        match e {
            Expr::Let(l) if is_native(&l.expr) => {
                let Pat::TupleStruct(t) = &*l.pat else {
                    return no("native pattern", e);
                };
                let Pat::Ident(i) = &t.elems[0] else {
                    return no("native pattern", e);
                };
                let v = format!("{}.native", self.me);
                self.subst.insert(i.ident.to_string(), v);
                Ok("true".into())
            }
            Expr::Let(l) => Ok(format!(
                "{} is {}",
                self.operand(&l.expr)?,
                self.pat(&l.pat)?
            )),
            Expr::Binary(b) if matches!(b.op, syn::BinOp::And(_)) => Ok(format!(
                "{} && {}",
                self.cond(&b.left)?,
                self.cond(&b.right)?
            )),
            Expr::Binary(b) if matches!(b.op, syn::BinOp::Or(_)) => Ok(format!(
                "({} || {})",
                self.cond(&b.left)?,
                self.cond(&b.right)?
            )),
            _ => {
                let s = self.expr(e)?;
                Ok(
                    if s.starts_with("match ") || s.starts_with("for ") || s.starts_with("if ") {
                        format!("({s})")
                    } else {
                        s
                    },
                )
            }
        }
    }
    fn block(&mut self, b: &syn::Block) -> R<String> {
        if b.stmts.is_empty() {
            return Ok("{}".into());
        }
        self.ind += 1;
        let r = self.stmts(&b.stmts);
        self.ind -= 1;
        Ok(format!("{{\n{}{}}}", r?, self.pad()))
    }
    fn stmts(&mut self, v: &[syn::Stmt]) -> R<String> {
        let mut o = String::new();
        for (i, s) in v.iter().enumerate() {
            let t = match s {
                syn::Stmt::Local(l) => {
                    let Some(init) = &l.init else {
                        return no("uninitialised let", l);
                    };
                    if let Expr::Closure(c) = &*init.expr
                        && let Pat::Ident(i) = &l.pat
                    {
                        self.lift(&i.ident.to_string(), c)?;
                        continue;
                    }
                    if let Pat::Ident(i) = &l.pat {
                        let t = self.guess(&init.expr);
                        self.types.insert(i.ident.to_string(), t);
                    }
                    if let Pat::Type(t) = &l.pat
                        && let Pat::Ident(i) = &*t.pat
                        && let Ok(ty) = self.typ(&t.ty)
                    {
                        self.types.insert(i.ident.to_string(), ty);
                    }
                    if let Pat::Tuple(t) = &l.pat {
                        for q in &t.elems {
                            if let Pat::Ident(i) = q {
                                self.types.insert(i.ident.to_string(), "u32".into());
                            }
                        }
                    }
                    if is_native(&init.expr)
                        && let Pat::TupleStruct(t) = &l.pat
                        && let Pat::Ident(i) = &t.elems[0]
                    {
                        let v = format!("{}.native", self.me);
                        self.subst.insert(i.ident.to_string(), v);
                        continue;
                    }
                    if init.diverge.is_none()
                        && let Pat::Slice(a) = (if let Pat::Type(t) = &l.pat {
                            &*t.pat
                        } else {
                            &l.pat
                        })
                    {
                        self.tmp += 1;
                        let v = format!("parts{}", self.tmp);
                        o.push_str(&format!(
                            "{}let {v} = {}\n",
                            self.pad(),
                            self.expr(&init.expr)?
                        ));
                        for (k, q) in a.elems.iter().enumerate() {
                            let q = self.pat(q)?;
                            if q != "_" {
                                o.push_str(&format!("{}let {q} = {v}[{k}]\n", self.pad()));
                            }
                        }
                        continue;
                    }
                    if let Some((_, d)) = &init.diverge {
                        let Expr::Block(b) = &**d else {
                            return no("let else", l);
                        };
                        format!(
                            "let {} = {} else {}",
                            self.pat(&l.pat)?,
                            self.expr(&init.expr)?,
                            self.block(&b.block)?
                        )
                    } else {
                        format!("let {} = {}", self.pat(&l.pat)?, self.expr(&init.expr)?)
                    }
                }
                syn::Stmt::Expr(e, semi) => {
                    let tail = semi.is_none() && i + 1 == v.len();
                    if tail { self.tail(e)? } else { self.expr(e)? }
                }
                syn::Stmt::Macro(m) => self.mac(&m.mac)?,
                syn::Stmt::Item(syn::Item::Use(_)) => continue,
                syn::Stmt::Item(i) => return no("nested item", i),
            };
            if t.is_empty() {
                continue;
            }
            o.push_str(&format!("{}{t}\n", self.pad()));
        }
        Ok(o)
    }
    /// A value in result position: Ok unwraps, and a fallible call propagates.
    fn tail(&mut self, e: &Expr) -> R<String> {
        if !self.fails {
            return self.expr(e);
        }
        match e {
            Expr::Call(c) if matches!(&*c.func, Expr::Path(p) if last(&p.path) == "Ok") => {
                let a = &c.args[0];
                if matches!(a, Expr::Tuple(t) if t.elems.is_empty()) {
                    Ok(String::new())
                } else {
                    self.expr(a)
                }
            }
            Expr::Call(c) if matches!(&*c.func, Expr::Path(p) if last(&p.path) == "Err") => {
                Ok(format!("fail {}", self.expr(&c.args[0])?))
            }
            Expr::MethodCall(m) if self.fallible.contains(&m.method.to_string()) => {
                Ok(format!("{}?", self.expr(e)?))
            }
            Expr::Call(c) if matches!(&*c.func, Expr::Path(p) if self.fallible.contains(&last(&p.path))) => {
                Ok(format!("{}?", self.expr(e)?))
            }
            Expr::Block(b) => self.block(&b.block),
            Expr::If(_)
            | Expr::Match(_)
            | Expr::Return(_)
            | Expr::Try(_)
            | Expr::Macro(_)
            | Expr::ForLoop(_)
            | Expr::Loop(_)
            | Expr::While(_) => self.expr_in(e, true),
            _ => no("result tail", e),
        }
    }
    fn expr(&mut self, e: &Expr) -> R<String> {
        self.expr_in(e, false)
    }
    fn branch(&mut self, b: &syn::Block, tail: bool) -> R<String> {
        if tail {
            self.block(b)
        } else {
            let f = self.fails;
            self.fails = false;
            let r = self.block_keep(b, f);
            self.fails = f;
            r
        }
    }
    fn block_keep(&mut self, b: &syn::Block, fails: bool) -> R<String> {
        // Statements inside may still return or fail; only the tail is a plain value.
        if b.stmts.is_empty() {
            return Ok("{}".into());
        }
        self.ind += 1;
        self.fails = fails;
        let n = b.stmts.len();
        let mut o = String::new();
        let mut err = None;
        for (i, s) in b.stmts.iter().enumerate() {
            let r = if i + 1 == n
                && let syn::Stmt::Expr(e, None) = s
            {
                self.expr(e).map(|t| {
                    if t.is_empty() {
                        t
                    } else {
                        format!("{}{t}\n", self.pad())
                    }
                })
            } else {
                self.stmts(std::slice::from_ref(s))
            };
            match r {
                Ok(t) => o.push_str(&t),
                Err(x) => {
                    err = Some(x);
                    break;
                }
            }
        }
        self.ind -= 1;
        if let Some(x) = err {
            return Err(x);
        }
        Ok(format!("{{\n{o}{}}}", self.pad()))
    }
    fn tail_words(&mut self, e: &Expr) -> R<String> {
        if let Expr::Call(c) = strip(e)
            && let Expr::Path(p) = &*c.func
        {
            match last(&p.path).as_str() {
                "Some" => return Ok(format!("{}.words()", self.operand(&c.args[0])?)),
                "refs" => return self.expr(&c.args[0]),
                _ => {}
            }
        }
        if let Expr::MethodCall(m) = strip(e)
            && m.method == "collect"
        {
            let mut y: &Expr = &m.receiver;
            if let Expr::MethodCall(k) = y
                && k.method == "into_iter"
            {
                y = &k.receiver;
            }
            if let Expr::Array(_) = y {
                return self.expr(y);
            }
            if let Expr::Call(c) = y
                && matches!(&*c.func, Expr::Path(p) if last(&p.path) == "once")
            {
                return Ok(format!("[{}]", self.expr(&c.args[0])?));
            }
        }
        if let Expr::Array(_) = strip(e) {
            return self.expr(strip(e));
        }
        Ok(format!("operand_words({})", self.expr(e)?))
    }
    fn closure1(&mut self, e: &Expr) -> R<(String, String)> {
        let Expr::Closure(c) = e else {
            return no("closure", e);
        };
        if c.inputs.len() != 1 {
            return no("closure arity", e);
        }
        let f = self.fails;
        self.fails = false;
        let r = (|| Ok((self.pat(&c.inputs[0])?, self.expr(&c.body)?)))();
        self.fails = f;
        r
    }
    /// Strips iter(), copied() and similar to the underlying sequence.
    fn seq(&mut self, e: &Expr) -> R<String> {
        match e {
            Expr::MethodCall(m)
                if matches!(
                    m.method.to_string().as_str(),
                    "iter" | "copied" | "cloned" | "into_iter"
                ) && m.args.is_empty() =>
            {
                self.seq(&m.receiver)
            }
            Expr::MethodCall(m)
                if matches!(
                    m.method.to_string().as_str(),
                    "map"
                        | "filter"
                        | "enumerate"
                        | "zip"
                        | "rev"
                        | "chain"
                        | "skip"
                        | "take"
                        | "filter_map"
                        | "flat_map"
                        | "windows"
                        | "chunks"
                        | "values"
                        | "keys"
                        | "range"
                ) =>
            {
                no("iterator", e)
            }
            Expr::Paren(p) => self.seq(&p.expr),
            Expr::Range(r) => {
                let (Some(a), Some(b)) = (&r.start, &r.end) else {
                    return no("range", e);
                };
                Ok(format!(
                    "{}{}{}",
                    self.operand(a)?,
                    if matches!(r.limits, syn::RangeLimits::Closed(_)) {
                        "..="
                    } else {
                        ".."
                    },
                    self.operand(b)?
                ))
            }
            _ => self.expr(e),
        }
    }
    fn is_iter(e: &Expr) -> bool {
        match e {
            Expr::MethodCall(m) => {
                matches!(
                    m.method.to_string().as_str(),
                    "iter"
                        | "into_iter"
                        | "map"
                        | "filter"
                        | "enumerate"
                        | "zip"
                        | "rev"
                        | "chain"
                        | "windows"
                        | "chunks"
                        | "values"
                        | "keys"
                        | "range"
                        | "copied"
                        | "filter_map"
                        | "flat_map"
                ) || Self::is_iter(&m.receiver)
            }
            Expr::Range(_) => true,
            Expr::Paren(p) => Self::is_iter(&p.expr),
            _ => false,
        }
    }
    fn expr_in(&mut self, e: &Expr, tail: bool) -> R<String> {
        Ok(match e {
            Expr::Lit(l) => match &l.lit {
                syn::Lit::Int(i) => {
                    let s = i.to_string();
                    let x = i.suffix();
                    if x == "usize" {
                        s.replace("usize", "u64")
                    } else {
                        s
                    }
                }
                _ => l.to_token_stream().to_string(),
            },
            Expr::Path(p) => self.path(&p.path)?,
            Expr::Paren(p) => {
                let s = self.expr(&p.expr)?;
                if s.starts_with('(') && balanced(&s) {
                    s
                } else {
                    format!("({s})")
                }
            }
            Expr::Group(g) => self.expr(&g.expr)?,
            Expr::Reference(r) => {
                if r.mutability.is_some() {
                    return no("mutable reference", e);
                }
                self.expr(&r.expr)?
            }
            Expr::Field(f) => format!("{}.{}", self.operand(&f.base)?, f.member.to_token_stream()),
            Expr::Index(i) => {
                let b = self.operand(&i.expr)?;
                if let Expr::Range(r) = &*i.index {
                    let a = r
                        .start
                        .as_ref()
                        .map(|x| self.operand(x))
                        .transpose()?
                        .unwrap_or("0".into());
                    let z = match &r.end {
                        Some(x) => self.operand(x)?,
                        None => format!("{b}.len()"),
                    };
                    if matches!(r.limits, syn::RangeLimits::Closed(_)) {
                        return no("closed slice", e);
                    }
                    format!("{b}[{a}..{z}]")
                } else {
                    format!("{b}[{}]", self.expr(&i.index)?)
                }
            }
            Expr::Tuple(t) => format!("({})", self.args(&t.elems)?.join(", ")),
            Expr::Array(a) => format!("[{}]", self.args(&a.elems)?.join(", ")),
            Expr::Repeat(r) => {
                let n = self.expr(&r.len)?;
                format!(
                    "[{}; {}]",
                    self.expr(&r.expr)?,
                    if n == "CBUF_COUNT" { "18".into() } else { n }
                )
            }
            Expr::Cast(c) => {
                let t = self.typ(&c.ty)?;
                format!("{}.to_{t}()", self.operand(&c.expr)?)
            }
            Expr::Unary(u) => match u.op {
                syn::UnOp::Deref(_) => self.expr(&u.expr)?,
                syn::UnOp::Neg(_) => format!("-{}", self.operand(&u.expr)?),
                _ => {
                    let int = matches!(strip(&u.expr), Expr::Lit(l) if matches!(l.lit, syn::Lit::Int(_)))
                        || u.expr
                            .to_token_stream()
                            .to_string()
                            .chars()
                            .all(|c| c.is_ascii_uppercase() || c == '_');
                    let s = self.operand(&u.expr)?;
                    format!("{}{s}", if int { "~" } else { "!" })
                }
            },
            Expr::Binary(b) => {
                use syn::BinOp::*;
                let op = b.op.to_token_stream().to_string();
                let bits = matches!(
                    b.op,
                    BitAnd(_)
                        | BitOr(_)
                        | BitXor(_)
                        | Shl(_)
                        | Shr(_)
                        | BitAndAssign(_)
                        | BitOrAssign(_)
                );
                let side = |s: &mut Self, x: &Expr| -> R<String> {
                    if matches!(b.op, And(_) | Or(_)) {
                        let t = s.cond(x)?;
                        Ok(
                            if matches!(strip(x), Expr::Binary(y) if matches!((b.op, y.op), (And(_), Or(_))))
                                && !(t.starts_with('(') && balanced(&t))
                            {
                                format!("({t})")
                            } else {
                                t
                            },
                        )
                    } else if let Expr::Binary(y) = x {
                        let same = matches!(
                            (b.op, y.op),
                            (Add(_), Add(_) | Mul(_))
                                | (Sub(_), Mul(_))
                                | (BitOr(_), BitOr(_))
                                | (BitAnd(_), BitAnd(_))
                                | (
                                    Eq(_) | Ne(_) | Lt(_) | Le(_) | Gt(_) | Ge(_),
                                    Add(_) | Sub(_) | Mul(_) | Div(_) | Rem(_)
                                )
                        );
                        let t = s.expr(x)?;
                        Ok(if same { t } else { format!("({t})") })
                    } else if bits {
                        if let Expr::Unary(u) = strip(x)
                            && matches!(u.op, syn::UnOp::Not(_))
                        {
                            Ok(format!("~{}", s.operand(&u.expr)?))
                        } else {
                            s.operand(x)
                        }
                    } else if matches!(b.op, AddAssign(_) | SubAssign(_) | BitOrAssign(_)) {
                        s.expr(x)
                    } else {
                        s.operand(x)
                    }
                };
                let l = side(self, &b.left)?;
                let r = side(self, &b.right)?;
                format!("{l} {op} {r}")
            }
            Expr::Assign(a) => format!("{} = {}", self.expr(&a.left)?, self.expr(&a.right)?),
            Expr::Block(b) => {
                if b.label.is_some() {
                    return no("label", e);
                }
                self.branch(&b.block, tail)?
            }
            Expr::If(i) => {
                let c = self.cond(&i.cond)?;
                let c = c.strip_prefix("true && ").map(str::to_string).unwrap_or(c);
                let mut s = format!("if {c} {}", self.branch(&i.then_branch, tail)?);
                if let Some((_, x)) = &i.else_branch {
                    let x = match &**x {
                        Expr::Block(b) => self.branch(&b.block, tail)?,
                        x => self.expr_in(x, tail)?,
                    };
                    s.push_str(&format!(" else {x}"));
                }
                s
            }
            Expr::Let(_) => self.cond(e)?,
            Expr::Match(m) => {
                let s = self.operand(&m.expr)?;
                self.ind += 1;
                let mut o = String::new();
                let mut bad = None;
                for a in &m.arms {
                    let r = (|| -> R<String> {
                        let p = self.pat(&a.pat)?;
                        let g = match &a.guard {
                            Some((_, g)) => format!(" if {}", self.cond(g)?),
                            None => String::new(),
                        };
                        let b = match &*a.body {
                            Expr::Block(b) => self.branch(&b.block, tail)?,
                            x => {
                                let t = if tail { self.tail(x)? } else { self.expr(x)? };
                                if t.is_empty() { "{}".into() } else { t }
                            }
                        };
                        Ok(format!("{}{p}{g} => {b}\n", self.pad()))
                    })();
                    match r {
                        Ok(x) => o.push_str(&x),
                        Err(x) => {
                            bad = Some(x);
                            break;
                        }
                    }
                }
                self.ind -= 1;
                if let Some(x) = bad {
                    return Err(x);
                }
                format!("match {s} {{\n{o}{}}}", self.pad())
            }
            Expr::ForLoop(f) => {
                if f.label.is_some() {
                    return no("label", e);
                }
                if let Expr::MethodCall(m) = &*f.expr
                    && m.method == "enumerate"
                {
                    let Pat::Tuple(t) = &*f.pat else {
                        return no("enumerate", &f.pat);
                    };
                    let i = self.pat(&t.elems[0])?;
                    let v = self.pat(&t.elems[1])?;
                    let s = self.seq(&m.receiver)?;
                    if s.contains("..") {
                        return no("enumerate range", e);
                    }
                    let i2 = if i == "_" { "at".into() } else { i };
                    self.ind += 1;
                    let p = self.pad();
                    self.ind -= 1;
                    let b = self.branch(&f.body, false)?;
                    return Ok(format!(
                        "for {i2} in 0..{s}.len() {{\n{p}let {v} = {s}[{i2}]\n{}",
                        &b[2..]
                    ));
                }
                if let Expr::MethodCall(m) = &*f.expr
                    && m.method == "zip"
                {
                    let Pat::Tuple(t) = &*f.pat else {
                        return no("zip", &f.pat);
                    };
                    let (a, b2) = (self.pat(&t.elems[0])?, self.pat(&t.elems[1])?);
                    let (x, y) = (self.seq(&m.receiver)?, self.seq(&m.args[0])?);
                    if x.contains("..") || y.contains("..") {
                        return no("zip range", e);
                    }
                    self.ind += 1;
                    let q = self.pad();
                    self.ind -= 1;
                    self.tmp += 1;
                    let k = format!("at{}", self.tmp);
                    let b = self.branch(&f.body, false)?;
                    return Ok(format!(
                        "for {k} in 0..std.num.min({x}.len(), {y}.len()) {{\n{q}let {a} = {x}[{k}]\n{q}let {b2} = {y}[{k}]\n{}",
                        &b[2..]
                    ));
                }
                if let Expr::MethodCall(m) = &*f.expr
                    && matches!(
                        m.method.to_string().as_str(),
                        "chunks" | "chunks_exact" | "windows"
                    )
                {
                    let v = self.pat(&f.pat)?;
                    if v.starts_with('(') {
                        return no("iterator", &f.expr);
                    }
                    let x = self.seq(&m.receiver)?;
                    let k = self.operand(&m.args[0])?;
                    self.ind += 1;
                    let q = self.pad();
                    self.ind -= 1;
                    self.tmp += 1;
                    let t = format!("at{}", self.tmp);
                    let b = self.branch(&f.body, false)?;
                    return Ok(if m.method == "windows" {
                        format!(
                            "for {t} in {k}..={x}.len() {{\n{q}let {v} = {x}[({t} - {k})..{t}]\n{}",
                            &b[2..]
                        )
                    } else {
                        format!(
                            "for {t} in 0..div_ceil_u64({x}.len(), {k}) {{\n{q}let {v} = {x}[({t} * {k})..std.num.min(({t} + 1) * {k}, {x}.len())]\n{}",
                            &b[2..]
                        )
                    });
                }
                if let Expr::MethodCall(m) = &*f.expr
                    && m.method == "rev"
                    && let Expr::Range(r) = strip(&m.receiver)
                    && let (Some(a), Some(z)) = (&r.start, &r.end)
                    && matches!(r.limits, syn::RangeLimits::HalfOpen(_))
                {
                    let v = self.pat(&f.pat)?;
                    let (a, z) = (self.operand(a)?, self.operand(z)?);
                    self.ind += 1;
                    let q = self.pad();
                    self.ind -= 1;
                    self.tmp += 1;
                    let k = format!("back{}", self.tmp);
                    let b = self.branch(&f.body, false)?;
                    return Ok(format!(
                        "for {k} in {a}..{z} {{\n{q}let {v} = {z} - 1 - ({k} - {a})\n{}",
                        &b[2..]
                    ));
                }
                let s = self.seq(&f.expr)?;
                let p = self.pat(&f.pat)?;
                if p.starts_with('(') {
                    self.ind += 1;
                    let q = self.pad();
                    self.ind -= 1;
                    let b = self.branch(&f.body, false)?;
                    return Ok(format!(
                        "for item in {s} {{\n{q}let {p} = item\n{}",
                        &b[2..]
                    ));
                }
                format!("for {p} in {s} {}", self.branch(&f.body, false)?)
            }
            Expr::While(w) => {
                if w.label.is_some() {
                    return no("label", e);
                }
                format!(
                    "while {} {}",
                    self.cond(&w.cond)?,
                    self.branch(&w.body, false)?
                )
            }
            Expr::Loop(w) => {
                if w.label.is_some() {
                    return no("label", e);
                }
                format!("loop {}", self.branch(&w.body, false)?)
            }
            Expr::Continue(c) => {
                if c.label.is_some() {
                    return no("label", e);
                }
                "continue".into()
            }
            Expr::Break(b) => {
                if b.label.is_some() {
                    return no("label", e);
                }
                match &b.expr {
                    Some(x) => format!("break {}", self.expr(x)?),
                    None => "break".into(),
                }
            }
            Expr::Return(r) => match &r.expr {
                None => "return".into(),
                Some(x) => {
                    if self.fails
                        && let Expr::Call(c) = &**x
                        && matches!(&*c.func, Expr::Path(p) if last(&p.path) == "Err")
                    {
                        return self.tail(x);
                    }
                    let t = if self.fails {
                        self.tail(x)?
                    } else {
                        self.expr(x)?
                    };
                    if t.is_empty() {
                        "return".into()
                    } else {
                        format!("return {t}")
                    }
                }
            },
            Expr::Try(t) => {
                if let Expr::MethodCall(m) = &*t.expr
                    && m.method == "ok_or"
                {
                    let r = self.operand(&m.receiver)?;
                    let x = self.expr(&m.args[0])?;
                    return Ok(format!(
                        "(if {r} is .Some(found) {{ found }} else {{ fail {x} }})"
                    ));
                }
                if let Expr::MethodCall(m) = &*t.expr
                    && m.method == "map_err"
                {
                    let r = self.expr(&m.receiver)?;
                    let Expr::Closure(c) = &m.args[0] else {
                        return no("map_err", e);
                    };
                    let x = self.expr(&c.body)?;
                    return Ok(format!(
                        "(if {r} is .Some(found) {{ found }} else {{ fail {x} }})"
                    ));
                }
                let s = self.expr(&t.expr)?;
                let known = match &*t.expr {
                    Expr::MethodCall(m) => self.fallible.contains(&m.method.to_string()),
                    Expr::Call(c) => {
                        matches!(&*c.func, Expr::Path(p) if self.fallible.contains(&last(&p.path)))
                    }
                    _ => false,
                };
                if !known {
                    if self.option_fn {
                        return Ok(format!(
                            "(if {s} is .Some(found) {{ found }} else {{ return .None }})"
                        ));
                    }
                    return no("optional ?", e);
                }
                format!("{s}?")
            }
            Expr::Struct(s) => {
                if let Some(r) = &s.rest {
                    if r.to_token_stream().to_string().contains("default") {
                        return no("struct update", r);
                    }
                    let b = self.expr(r)?;
                    let p = self.pad();
                    let mut o = format!("{{\n{p}    let held = {b}\n");
                    for f in &s.fields {
                        o.push_str(&format!(
                            "{p}    held.{} = {}\n",
                            f.member.to_token_stream(),
                            self.expr(&f.expr)?
                        ));
                    }
                    return Ok(format!("{o}{p}    held\n{p}}}"));
                }
                let n = last(&s.path);
                let head = if let Some(o) = owner(&s.path)
                    && (self.enums.contains(&o) || o == "Error")
                {
                    format!(".{n}")
                } else if n == "Self" {
                    self.ty.clone()
                } else {
                    self.unique(owner(&s.path).as_deref(), &n)
                };
                let v = s
                    .fields
                    .iter()
                    .map(|f| {
                        let m = f.member.to_token_stream().to_string();
                        let x = self.expr(&f.expr)?;
                        Ok(if m == x { x } else { format!("{m}: {x}") })
                    })
                    .collect::<R<Vec<_>>>()?;
                format!("{head} {{ {} }}", v.join(", "))
            }
            Expr::Macro(m) => self.mac(&m.mac)?,
            Expr::Call(c) => self.call(c)?,
            Expr::MethodCall(m) => self.method(m)?,
            _ => return no("expression", e),
        })
    }
    fn mac(&mut self, m: &syn::Macro) -> R<String> {
        let n = last(&m.path);
        match n.as_str() {
            "spv_result" | "spv_binary" | "spv_unary" | "spv_shift" => {
                let a: SpvArgs = m.parse_body().map_err(|e| e.to_string())?;
                let mut v = vec![];
                for (f, x) in &a.rest {
                    if matches!(x, Expr::Path(p) if last(&p.path) == "None") {
                        continue;
                    }
                    let f = f.as_deref().unwrap_or("");
                    if f == "pair_id_ref_id_ref" {
                        let mut y = x;
                        while let Expr::MethodCall(m) = y {
                            y = &m.receiver;
                        }
                        let Expr::Array(a) = y else {
                            return no("spv operand list", x);
                        };
                        for q in &a.elems {
                            let Expr::Tuple(t) = q else {
                                return no("spv operand list", x);
                            };
                            for z in &t.elems {
                                v.push(self.expr(z)?);
                            }
                        }
                        continue;
                    }
                    if matches!(f, "indexes" | "id_ref" | "constituents")
                        && a.rest.len() == 1
                        && let Expr::Call(c) = x
                        && matches!(&*c.func, Expr::Path(p) if last(&p.path) == "refs")
                    {
                        let l = self.expr(&c.args[0])?;
                        return Ok(format!(
                            "{}.result({}, {}, {l})",
                            self.expr(&a.module)?,
                            shout(&a.op.to_string()),
                            self.expr(&a.ty)?
                        ));
                    }
                    if matches!(
                        f,
                        "image_operands"
                            | "memory_access"
                            | "indexes"
                            | "id_ref"
                            | "constituents"
                            | "cooperative_matrix_operands"
                    ) {
                        let t = self.tail_words(x)?;
                        return Ok(format!(
                            "{}.result_with({}, {}, [{}], {t})",
                            self.expr(&a.module)?,
                            shout(&a.op.to_string()),
                            self.expr(&a.ty)?,
                            v.join(", ")
                        ));
                    }
                    if matches!(
                        f,
                        "indexes"
                            | "constituents"
                            | "id_ref"
                            | "pair_id_ref_id_ref"
                            | "image_operands"
                            | "memory_access"
                            | "cooperative_matrix_operands"
                    ) {
                        return no("spv operand list", x);
                    }
                    v.push(self.expr(x)?);
                }
                Ok(format!(
                    "{}.result({}, {}, [{}])",
                    self.expr(&a.module)?,
                    shout(&a.op.to_string()),
                    self.expr(&a.ty)?,
                    v.join(", ")
                ))
            }
            "matches" => {
                let a: Matches = m.parse_body().map_err(|e| e.to_string())?;
                let s = self.operand(&a.e)?;
                let simple = !matches!(a.p, Pat::Or(_) | Pat::Range(_) | Pat::Lit(_));
                let p = self.pat(&a.p)?;
                if simple {
                    return Ok(match &a.g {
                        Some(g) => format!("({s} is {p} && {})", self.cond(g)?),
                        None => format!("({s} is {p})"),
                    });
                }
                let g = match &a.g {
                    Some(g) => format!(" if {}", self.cond(g)?),
                    None => String::new(),
                };
                let i = self.pad();
                Ok(format!(
                    "(match {s} {{\n{i}    {p}{g} => true\n{i}    _ => false\n{i}}})"
                ))
            }
            "vec" => {
                if let Ok(r) = syn::parse2::<syn::ExprRepeat>({
                    let t = &m.tokens;
                    quote::quote!([#t])
                }) {
                    return Ok(format!(
                        "Vec.filled({}, {})",
                        self.expr(&r.len)?,
                        self.expr(&r.expr)?
                    ));
                }
                let a = m
                    .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
                    .map_err(|e| e.to_string())?;
                Ok(format!("[{}]", self.args(&a)?.join(", ")))
            }
            "debug_assert" | "debug_assert_eq" | "assert" | "assert_eq" => Ok(String::new()),
            "unreachable" => Ok("impossible()".into()),
            _ => no("macro", m),
        }
    }
    fn call(&mut self, c: &syn::ExprCall) -> R<String> {
        let Expr::Path(p) = &*c.func else {
            return no("call", c);
        };
        let n = last(&p.path);
        let o = owner(&p.path);
        if o.is_none()
            && let Some((full, caps, me)) = self.closures.get(&n).cloned()
        {
            let mut v = vec![];
            if me {
                v.push(format!("mut {}", self.me));
            }
            for a in &c.args {
                v.push(
                    if matches!(strip(a), Expr::Path(p) if last(&p.path) == "self") {
                        format!("mut {}", self.me)
                    } else {
                        self.arg(a)?
                    },
                );
            }
            v.extend(
                caps.iter()
                    .map(|k| self.subst.get(k).cloned().unwrap_or(name(k))),
            );
            return Ok(format!("{full}({})", v.join(", ")));
        }
        let one = |s: &mut Self| s.operand(&c.args[0]);
        match (o.as_deref(), n.as_str()) {
            (
                Some("IdRef" | "IdScope" | "IdMemorySemantics" | "LiteralInteger" | "IdResultType"),
                "from",
            )
            | (None, "LiteralInteger" | "IdResult") => return self.expr(&c.args[0]),
            (
                Some(t @ ("u32" | "u64" | "i32" | "i64" | "usize" | "u8" | "u16" | "f32")),
                "from",
            ) => {
                return Ok(format!(
                    "{}.to_{}()",
                    one(self)?,
                    if t == "usize" { "u64" } else { t }
                ));
            }
            (None, "Some") => return Ok(format!(".Some({})", self.expr(&c.args[0])?)),
            (Some("Vec" | "BTreeSet"), "new") => {
                return Ok(if o.as_deref() == Some("Vec") {
                    "[]"
                } else {
                    "Set.new()"
                }
                .into());
            }
            (Some("BTreeMap"), "new") => return Ok("std.BTreeMap.new()".into()),
            (Some("Default"), "default") => return no("default", c),
            (Some("mem"), "take") => {
                let Expr::Reference(r) = &c.args[0] else {
                    return no("take", c);
                };
                return Ok(format!("std.mem.take(mut {})", self.expr(&r.expr)?));
            }
            _ => {}
        }
        if let Some(o) = &o {
            if let Some(f) = self.tuple.get(&(o.clone(), n.clone())).cloned() {
                let a = self.args(&c.args)?;
                return Ok(format!(
                    ".{n} {{ {} }}",
                    f.iter()
                        .zip(a)
                        .map(|(f, a)| if *f == a { a } else { format!("{f}: {a}") })
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            let up = o.chars().next().unwrap().is_uppercase();
            let own = if o == "Self" {
                self.ty.clone()
            } else {
                let k = p.path.segments.len();
                self.unique(
                    (k > 2)
                        .then(|| p.path.segments[k - 3].ident.to_string())
                        .as_deref(),
                    o,
                )
            };
            let a = self.args(&c.args)?.join(", ");
            return if up && !self.enums.contains(o) && spv(o).is_none() {
                Ok(format!("{own}.{n}({a})"))
            } else if !up {
                let l = local(o, &n);
                Ok(format!(
                    "{}({a})",
                    if l == n { self.unique(Some(o), &n) } else { l }
                ))
            } else {
                no("call", c)
            };
        }
        let f = self.unique(None, &n);
        Ok(format!("{}({})", name(&f), self.args(&c.args)?.join(", ")))
    }
    fn method(&mut self, m: &syn::ExprMethodCall) -> R<String> {
        let n = m.method.to_string();
        let rs = m.receiver.to_token_stream().to_string();
        if n == "unwrap"
            && let Expr::MethodCall(i) = &*m.receiver
            && matches!(i.method.to_string().as_str(), "as_ref" | "as_mut")
        {
            let r = i.receiver.to_token_stream().to_string();
            if r == "self . native" {
                return Ok(format!("{}.native", self.me));
            }
        }
        if matches!(n.as_str(), "as_ref" | "as_mut") && rs == "self . native" {
            return no("native option", m);
        }
        if is_native(&m.receiver) && !rs.ends_with("unwrap ()")
            || matches!(&*m.receiver, Expr::MethodCall(i) if i.method == "as_ref" && is_native(&i.receiver))
        {
            match n.as_str() {
                "is_some" => return Ok("true".into()),
                "is_none" => return Ok("false".into()),
                "is_some_and" | "map" | "and_then" | "map_or" | "is_none_or" => {
                    let Some(Expr::Closure(c)) = m.args.last() else {
                        return no("native option", m);
                    };
                    let Pat::Ident(i) = &c.inputs[0] else {
                        return no("native option", m);
                    };
                    let v = format!("{}.native", self.me);
                    let k = i.ident.to_string();
                    let old = self.subst.insert(k.clone(), v);
                    let r = self.expr(&c.body);
                    match old {
                        Some(o) => {
                            self.subst.insert(k, o);
                        }
                        None => {
                            self.subst.remove(&k);
                        }
                    }
                    return Ok(format!("({})", r?));
                }
                _ => {}
            }
        }
        if n == "as_ref" || n == "as_mut" || n == "as_deref" {
            return self.expr(&m.receiver);
        }
        let module = rs.ends_with("module");
        if module {
            match n.as_str() {
                "decorate" => {
                    let t = self.expr(&m.args[0])?;
                    let (d, a) = self.spv_value(&m.args[1])?;
                    return Ok(format!(
                        "{}.decorate({t}, {d}, {a})",
                        self.expr(&m.receiver)?
                    ));
                }
                "member_decorate" => {
                    let t = self.expr(&m.args[0])?;
                    let i = self.expr(&m.args[1])?;
                    let (d, a) = self.spv_value(&m.args[2])?;
                    return Ok(format!(
                        "{}.member_decorate({t}, {i}, {d}, {a})",
                        self.expr(&m.receiver)?
                    ));
                }
                "execution_mode" => {
                    let t = self.expr(&m.args[0])?;
                    let (d, a) = self.spv_value(&m.args[1])?;
                    return Ok(format!(
                        "{}.execution_mode({t}, {d}, {a})",
                        self.expr(&m.receiver)?
                    ));
                }
                "type_float" => return Ok(format!("{}.type_float(32)", self.expr(&m.receiver)?)),
                "type_half" => return Ok(format!("{}.type_float(16)", self.expr(&m.receiver)?)),
                "type_function" => {
                    return Ok(format!(
                        "{}.type_function({}, [])",
                        self.expr(&m.receiver)?,
                        self.expr(&m.args[0])?
                    ));
                }
                "type_function_params" => {
                    return Ok(format!(
                        "{}.type_function({})",
                        self.expr(&m.receiver)?,
                        self.args(&m.args)?.join(", ")
                    ));
                }
                "function_control" => {
                    return Ok(format!(
                        "{}.function({})",
                        self.expr(&m.receiver)?,
                        self.args(&m.args)?.join(", ")
                    ));
                }
                "function" => {
                    return Ok(format!(
                        "{}.function({}, CONTROL_NONE)",
                        self.expr(&m.receiver)?,
                        self.args(&m.args)?.join(", ")
                    ));
                }
                "const_true" | "const_false" => {
                    return Ok(format!(
                        "{}.const_bool({}, {})",
                        self.expr(&m.receiver)?,
                        self.expr(&m.args[0])?,
                        n == "const_true"
                    ));
                }
                "emit" => {
                    let r = self.expr(&m.receiver)?;
                    return match &m.args[0] {
                        Expr::Path(p) => Ok(format!("{r}.void({}, [])", shout(&last(&p.path)))),
                        Expr::Struct(s) => {
                            let mut v = vec![];
                            for f in &s.fields {
                                let k = f.member.to_token_stream().to_string();
                                if matches!(&f.expr, Expr::Path(p) if last(&p.path) == "None") {
                                    continue;
                                }
                                if matches!(
                                    k.as_str(),
                                    "image_operands"
                                        | "memory_access"
                                        | "id_ref"
                                        | "indexes"
                                        | "loop_control"
                                ) {
                                    let t = self.tail_words(&f.expr)?;
                                    return Ok(format!(
                                        "{r}.void_with({}, [{}], {t})",
                                        shout(&last(&s.path)),
                                        v.join(", ")
                                    ));
                                }
                                if k == "target" {
                                    return no("emit operand list", m);
                                }
                                v.push(self.expr(&f.expr)?);
                            }
                            Ok(format!(
                                "{r}.void({}, [{}])",
                                shout(&last(&s.path)),
                                v.join(", ")
                            ))
                        }
                        _ => no("emit", m),
                    };
                }
                _ => {}
            }
        }
        let iter = Self::is_iter(&m.receiver);
        let i = self.pad();
        match n.as_str() {
            "then_some" => {
                let c = self.expr(&m.receiver)?;
                let v = self.expr(&m.args[0])?;
                return Ok(format!("(if {c} {{ Option.Some({v}) }} else {{ .None }})"));
            }
            "then" => {
                let Expr::Closure(k) = &m.args[0] else {
                    return no("method", m);
                };
                let c = self.expr(&m.receiver)?;
                let v = self.expr(&k.body)?;
                return Ok(format!("(if {c} {{ Option.Some({v}) }} else {{ .None }})"));
            }
            "and_then" if !iter => {
                let r = self.operand(&m.receiver)?;
                if let Expr::Path(p) = &m.args[0] {
                    return Ok(format!(
                        "(if {r} is .Some(v) {{ {}(v) }} else {{ .None }})",
                        last(&p.path)
                    ));
                }
                let (p, b) = self.closure1(&m.args[0])?;
                return Ok(format!("(if {r} is .Some({p}) {{ {b} }} else {{ .None }})"));
            }
            "filter" if !iter => {
                let r = self.operand(&m.receiver)?;
                let (p, b) = self.closure1(&m.args[0])?;
                return Ok(format!(
                    "(if {r} is .Some({p}) && {b} {{ Option.Some({p}) }} else {{ .None }})"
                ));
            }
            "find" => {
                let s = self.seq(&m.receiver)?;
                let (p, b) = self.closure1(&m.args[0])?;
                if p.starts_with('(') {
                    return no("iterator", m);
                }
                return Ok(format!(
                    "(for {p} in {s} {{\n{i}    if {b} {{\n{i}        break Option.Some({p})\n{i}    }}\n{i}}} else {{\n{i}    .None\n{i}}})"
                ));
            }
            "get" => {
                return Ok(format!(
                    "{}.get_cloned({})",
                    self.operand(&m.receiver)?,
                    self.expr(&m.args[0])?
                ));
            }
            "extend" => {
                let s = self.seq(&m.args[0])?;
                let r = self.operand(&m.receiver)?;
                return Ok(format!("for item in {s} {{\n{i}    {r}.push(item)\n{i}}}"));
            }
            "is_some_and" | "is_none_or" | "is_ok_and" => {
                let r = self.operand(&m.receiver)?;
                if let Expr::Path(f) = &m.args[0] {
                    return Ok(format!(
                        "(if {r} is .Some(v) {{ {}(v) }} else {{ {} }})",
                        last(&f.path),
                        n == "is_none_or"
                    ));
                }
                let (p, b) = self.closure1(&m.args[0])?;
                return Ok(format!(
                    "(if {r} is .Some({p}) {{ {b} }} else {{ {} }})",
                    n == "is_none_or"
                ));
            }
            "map_or" if !iter => {
                let r = self.operand(&m.receiver)?;
                let d = self.expr(&m.args[0])?;
                let (p, b) = self.closure1(&m.args[1])?;
                return Ok(format!("(if {r} is .Some({p}) {{ {b} }} else {{ {d} }})"));
            }
            "map" if !iter => {
                let r = self.operand(&m.receiver)?;
                let (p, b) = self.closure1(&m.args[0])?;
                return Ok(format!(
                    "(if {r} is .Some({p}) {{ Option.Some({b}) }} else {{ .None }})"
                ));
            }
            "any" | "all" => {
                if let Expr::MethodCall(x) = &*m.receiver
                    && x.method == "enumerate"
                {
                    return no("iterator", m);
                }
                let s = self.seq(&m.receiver)?;
                let (p, b) = self.closure1(&m.args[0])?;
                let (p, l) = if p.starts_with('(') {
                    ("item".to_string(), format!("{i}    let {p} = item\n"))
                } else {
                    (p, String::new())
                };
                let any = n == "any";
                return Ok(format!(
                    "(for {p} in {s} {{\n{l}{i}    if {} {{\n{i}        break {any}\n{i}    }}\n{i}}} else {{\n{i}    {}\n{i}}})",
                    if any { b } else { format!("!({b})") },
                    !any
                ));
            }
            "collect" => {
                if let Expr::MethodCall(x) = &*m.receiver
                    && x.method == "map"
                {
                    if let Expr::MethodCall(y) = &*x.receiver
                        && y.method == "enumerate"
                    {
                        return no("iterator", m);
                    }
                    let s = self.seq(&x.receiver)?;
                    let (p, b) = self.closure1(&x.args[0])?;
                    if p.starts_with('(') {
                        return no("iterator", m);
                    }
                    return Ok(format!(
                        "{{\n{i}    let out = []\n{i}    for {p} in {s} {{\n{i}        out.push({b})\n{i}    }}\n{i}    out\n{i}}}"
                    ));
                }
                return no("collect", m);
            }
            "unwrap_or" => {
                return Ok(format!(
                    "({} ?? {})",
                    self.operand(&m.receiver)?,
                    self.expr(&m.args[0])?
                ));
            }
            "unwrap_or_else" | "ok_or_else" if !iter && n == "unwrap_or_else" => {
                let r = self.operand(&m.receiver)?;
                let x = match &m.args[0] {
                    Expr::Closure(c) if c.inputs.is_empty() => self.expr(&c.body)?,
                    a => return no("method", a),
                };
                return Ok(format!(
                    "(if {r} is .Some(found) {{ found }} else {{ {x} }})"
                ));
            }
            "retain" => {
                let r = self.operand(&m.receiver)?;
                let (p, b) = self.closure1(&m.args[0])?;
                return Ok(format!("{r}.retain {{ {p} => {b} }}"));
            }
            "checked_add" | "checked_mul" | "checked_sub" | "checked_div" => {
                return Ok(format!(
                    "{n}({}, {})",
                    self.expr(&m.receiver)?,
                    self.expr(&m.args[0])?
                ));
            }
            "binary_search" => {
                return Ok(format!(
                    "position_of({}, {})",
                    self.expr(&m.receiver)?,
                    self.expr(&m.args[0])?
                ));
            }
            "is_ok" => return Ok(format!("{}.is_some()", self.operand(&m.receiver)?)),
            "is_err" => return Ok(format!("{}.is_none()", self.operand(&m.receiver)?)),
            "ok" => return self.expr(&m.receiver),
            "first" | "last" => {
                let r = self.operand(&m.receiver)?;
                return Ok(if n == "first" {
                    format!("{r}.get_cloned(0)")
                } else {
                    format!("last_of({r})")
                });
            }
            "get_mut" | "clone" if n == "clone" => {
                return Ok(format!("{}.clone()", self.operand(&m.receiver)?));
            }
            "position" => {
                let s = self.seq(&m.receiver)?;
                let (p, b) = self.closure1(&m.args[0])?;
                self.tmp += 1;
                let k = format!("at{}", self.tmp);
                return Ok(format!(
                    "(for {k} in 0..{s}.len() {{\n{i}    let {p} = {s}[{k}]\n{i}    if {b} {{\n{i}        break Option.Some({k})\n{i}    }}\n{i}}} else {{\n{i}    .None\n{i}}})"
                ));
            }
            "unwrap" if !iter => return Ok(format!("required({})", self.expr(&m.receiver)?)),
            "min" | "max" if m.args.len() == 1 => {
                return Ok(format!(
                    "std.num.{n}({}, {})",
                    self.expr(&m.receiver)?,
                    self.expr(&m.args[0])?
                ));
            }
            "copied" | "cloned" | "as_slice" | "to_vec" | "as_deref_mut" if !iter => {
                return if n == "to_vec" {
                    Ok(format!("{}.clone()", self.operand(&m.receiver)?))
                } else {
                    self.expr(&m.receiver)
                };
            }
            "is_multiple_of" => {
                return Ok(format!(
                    "({} % {} == 0)",
                    self.operand(&m.receiver)?,
                    self.operand(&m.args[0])?
                ));
            }
            "div_ceil" => {
                return Ok(format!(
                    "div_ceil({}, {})",
                    self.expr(&m.receiver)?,
                    self.expr(&m.args[0])?
                ));
            }
            "contains" if matches!(strip(&m.receiver), Expr::Range(_)) => {
                let Expr::Range(r) = strip(&m.receiver) else {
                    unreachable!()
                };
                let (Some(a), Some(b)) = (&r.start, &r.end) else {
                    return no("range", m);
                };
                let v = self.operand(&m.args[0])?;
                return Ok(format!(
                    "({v} >= {} && {v} {} {})",
                    self.operand(a)?,
                    if matches!(r.limits, syn::RangeLimits::Closed(_)) {
                        "<="
                    } else {
                        "<"
                    },
                    self.operand(b)?
                ));
            }
            "contains_key" => {
                return Ok(format!(
                    "{}.contains({})",
                    self.operand(&m.receiver)?,
                    self.expr(&m.args[0])?
                ));
            }
            "or_else" | "unwrap_or_else" | "unwrap_or_default" | "filter" | "fold" | "zip"
            | "rev" | "map_err" | "ok" | "ok_or" | "entry" | "get_or_insert_with" | "retain"
            | "reduce" | "flatten" | "chain" | "position" | "sort_by_key" | "iter_mut"
            | "windows" | "chunks" | "values" | "count" | "map_while" | "dedup"
            | "binary_search" | "enumerate" | "get_mut" | "last" | "first" | "sum" | "map"
            | "map_or" | "max_by_key" | "min_by_key" | "keys" | "range" | "checked_add"
            | "checked_mul" | "checked_sub" | "checked_div" | "try_into" | "iter" | "into_iter"
            | "next" => return no("method", m),
            _ => {}
        }
        let r = self.operand(&m.receiver)?;
        Ok(format!(
            "{r}.{}({})",
            name(&n),
            self.args(&m.args)?.join(", ")
        ))
    }
    fn func(&mut self, sig: &syn::Signature, b: &syn::Block, public: bool) -> R<String> {
        if !sig.generics.params.is_empty() && sig.generics.type_params().next().is_some() {
            return no("generic fn", sig);
        }
        let mut a = vec![];
        for x in &sig.inputs {
            a.push(match x {
                syn::FnArg::Receiver(r) => {
                    if r.reference.is_none() && !self.ty_copy() {
                        return no("self by value", r);
                    }
                    format!(
                        "{}{}: {}",
                        if r.mutability.is_some() && r.reference.is_some() {
                            "mut "
                        } else {
                            ""
                        },
                        self.me,
                        self.ty
                    )
                }
                syn::FnArg::Typed(t) => {
                    let m = matches!(&*t.ty, Type::Reference(r) if r.mutability.is_some());
                    let p = match &*t.pat {
                        Pat::Ident(i) => name(&i.ident.to_string()),
                        Pat::Wild(_) => "_unused".into(),
                        _ => return no("parameter", t),
                    };
                    let shadow = matches!(&*t.pat, Pat::Ident(i) if i.mutability.is_some());
                    let _ = shadow;
                    format!("{}{p}: {}", if m { "mut " } else { "" }, self.typ(&t.ty)?)
                }
            });
        }
        let (ret, fails) = match &sig.output {
            syn::ReturnType::Default => (None, false),
            syn::ReturnType::Type(_, t) => {
                if let Type::Path(p) = &**t
                    && last(&p.path) == "Result"
                {
                    let syn::PathArguments::AngleBracketed(g) =
                        &p.path.segments.last().unwrap().arguments
                    else {
                        return no("result", t);
                    };
                    let Some(syn::GenericArgument::Type(x)) = g.args.first() else {
                        return no("result", t);
                    };
                    let x = self.typ(x)?;
                    (Some(x), true)
                } else {
                    (Some(self.typ(t)?), false)
                }
            }
        };
        self.fails = fails;
        self.ind = 0;
        self.subst.clear();
        self.tmp = 0;
        self.lifted.clear();
        self.closures.clear();
        self.types.clear();
        self.fname = sig.ident.to_string();
        self.option_fn = matches!(&ret, Some(r) if r.starts_with("Option<"));
        for p in &a {
            let p = p.trim_start_matches("mut ");
            if let Some((n, t)) = p.split_once(": ") {
                self.types.insert(n.into(), t.into());
            }
        }
        let mut body = self.block(b)?;
        // A mutable by-value parameter becomes a shadowing local.
        for x in &sig.inputs {
            if let syn::FnArg::Typed(t) = x
                && let Pat::Ident(i) = &*t.pat
                && i.mutability.is_some()
                && !matches!(&*t.ty, Type::Reference(_))
            {
                body = format!(
                    "{{\n    let {0} = {0}\n{1}",
                    name(&i.ident.to_string()),
                    &body[2..]
                );
            }
        }
        for l in std::mem::take(&mut self.lifted) {
            body.push_str(&format!("\n\n{l}"));
        }
        let _ = public;
        let n = sig.ident.to_string();
        let n = if self.ty.is_empty() {
            self.unique(None, &n)
        } else {
            n
        };
        let owner = if sig.receiver().is_some() || !self.ty.is_empty() {
            format!("{}.", self.ty)
        } else {
            String::new()
        };
        Ok(format!(
            "fn {owner}{}({}){}{} {body}\n",
            name(&n),
            a.join(", "),
            match &ret {
                Some(r) => format!(" -> {r}"),
                None => String::new(),
            },
            if fails { " fails { Error }" } else { "" }
        ))
    }
    fn ty_copy(&self) -> bool {
        true
    }
}
fn is_native(e: &Expr) -> bool {
    let s = strip(e).to_token_stream().to_string();
    matches!(
        s.as_str(),
        "self . native"
            | "self . native . as_ref ()"
            | "self . native . as_mut ()"
            | "g . native"
            | "this . native"
    )
}
fn local(module: &str, n: &str) -> String {
    match (module, n) {
        ("attribute", "slot") => "attribute_slot".into(),
        ("decode", "source") => "decode_source".into(),
        ("decode", "half_source") => "decode_half_source".into(),
        ("texture", "destinations") => "tex_destinations".into(),
        ("texture", "operands") => "tex_operands".into(),
        _ => name(n),
    }
}
fn balanced(s: &str) -> bool {
    let mut d = 0;
    for (i, c) in s.char_indices() {
        match c {
            '(' => d += 1,
            ')' => {
                d -= 1;
                if d == 0 && i + 1 != s.len() {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}
fn name(n: &str) -> String {
    match n {
        "region" | "test" | "move" | "from" | "needs" | "fails" | "layer" | "service"
        | "provide" | "linear" | "view" | "use_" | "namespace" | "op"
            if n != "op" =>
        {
            format!("{}_", n.trim_end_matches('_'))
        }
        _ => n.to_string(),
    }
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let out = &a[0];
    let files = &a[1..];
    std::fs::create_dir_all(out).unwrap();
    let mut cx = Cx::default();
    for f in ["switch_u32", "finish"] {
        cx.fallible.insert(f.into());
    }
    for e in [
        "Stage",
        "Inst",
        "Val",
        "Dest",
        "Alu",
        "Cmp",
        "Term",
        "Node",
        "IslandBody",
        "Scalar",
        "ImageShape",
        "ImageKind",
        "ImageHandle",
        "DriverKind",
        "ConversionRound",
        "MultiplyRound",
        "ControlFlow",
        "TessDomain",
        "TessSpacing",
        "GeometryInput",
        "MeshOutput",
        "AttributeSlot",
        "Slot",
    ] {
        cx.enums.insert(e.into());
    }
    for (e, v, f) in [
        ("Val", "Reg", "index"),
        ("Val", "Ur", "index"),
        ("Val", "Imm", "bits"),
        ("Dest", "Reg", "index"),
        ("Dest", "Ur", "index"),
        ("Term", "Fall", "next"),
        ("Alu", "F2I", "conversion"),
        ("Alu", "I2F", "conversion"),
        ("Slot", "Position", "component"),
        ("Slot", "FragCoord", "component"),
        ("Slot", "PointCoord", "component"),
    ] {
        cx.tuple.insert((e.into(), v.into()), vec![f.into()]);
    }
    let parsed: Vec<_> = files
        .iter()
        .map(|f| {
            (
                f.clone(),
                syn::parse_file(&std::fs::read_to_string(f).unwrap()).unwrap(),
            )
        })
        .collect();
    fn is_result(s: &syn::Signature) -> bool {
        matches!(&s.output, syn::ReturnType::Type(_, t) if matches!(&**t, Type::Path(p) if last(&p.path) == "Result"))
    }
    fn walk<'a>(items: &'a [syn::Item], o: &mut Vec<&'a syn::Item>) {
        for i in items {
            if let syn::Item::Mod(m) = i {
                if let Some((_, v)) = &m.content {
                    walk(v, o)
                }
            } else {
                o.push(i)
            }
        }
    }
    for (_, f) in &parsed {
        let mut v = vec![];
        walk(&f.items, &mut v);
        for i in v {
            match i {
                syn::Item::Fn(f) if is_result(&f.sig) => {
                    cx.fallible.insert(f.sig.ident.to_string());
                }
                syn::Item::Impl(m) => {
                    for x in &m.items {
                        if let syn::ImplItem::Fn(f) = x
                            && is_result(&f.sig)
                        {
                            cx.fallible.insert(f.sig.ident.to_string());
                        }
                    }
                }
                syn::Item::Enum(e) => {
                    cx.enums.insert(e.ident.to_string());
                    for v in &e.variants {
                        if let syn::Fields::Unnamed(u) = &v.fields {
                            let f: Vec<String> = if u.unnamed.len() == 1 {
                                vec!["value".into()]
                            } else {
                                (0..u.unnamed.len())
                                    .map(|i| ["first", "second", "third", "fourth"][i].to_string())
                                    .collect()
                            };
                            cx.tuple
                                .insert((e.ident.to_string(), v.ident.to_string()), f);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let module_of = |p: &str| {
        let t = p.trim_end_matches(".rs").trim_end_matches("/mod");
        let mut w = t.rsplit('/');
        let f = w.next().unwrap();
        if f == "outlined" {
            format!("{}_{f}", w.next().unwrap())
        } else {
            f.to_string()
        }
    };
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    for (_, f) in &parsed {
        let mut v = vec![];
        walk(&f.items, &mut v);
        for i in v {
            let n = match i {
                syn::Item::Fn(f) => f.sig.ident.to_string(),
                syn::Item::Struct(s) => s.ident.to_string(),
                syn::Item::Enum(e) => e.ident.to_string(),
                syn::Item::Const(c) => c.ident.to_string(),
                _ => continue,
            };
            *seen.entry(n).or_default() += 1;
        }
    }
    cx.clash = seen.into_iter().filter(|x| x.1 > 1).map(|x| x.0).collect();
    for n in ["Region", "straight", "State", "prove", "blocks"] {
        cx.clash.insert(n.into());
    }
    let (mut ok, mut bad) = (0, 0);
    let mut why: BTreeMap<String, usize> = BTreeMap::new();
    let todo = std::cell::RefCell::new(String::new());
    for (path, f) in &parsed {
        let o = std::cell::RefCell::new(String::new());
        let src = std::fs::read_to_string(path).unwrap();
        let lines: Vec<&str> = src.lines().collect();
        cx.module = module_of(path);
        let mut v = vec![];
        walk(&f.items, &mut v);
        let mut fun = |cx: &mut Cx,
                       sig: &syn::Signature,
                       b: &syn::Block,
                       attrs: &[syn::Attribute],
                       span: proc_macro2::Span| {
            let doc: String = attrs
                .iter()
                .filter(|a| a.path().is_ident("doc"))
                .filter_map(|a| {
                    if let syn::Meta::NameValue(m) = &a.meta
                        && let Expr::Lit(l) = &m.value
                        && let syn::Lit::Str(s) = &l.lit
                    {
                        Some(format!("///{}\n", s.value()))
                    } else {
                        None
                    }
                })
                .collect();
            match cx.func(sig, b, true) {
                Ok(t) => {
                    ok += 1;
                    o.borrow_mut().push_str(&format!("\n{doc}{t}"));
                }
                Err(e) => {
                    bad += 1;
                    *why.entry(e.split(':').next().unwrap().to_string())
                        .or_default() += 1;
                    let (s, t) = (span.start().line, b.brace_token.span.close().end().line);
                    todo.borrow_mut().push_str(&format!(
                        "### {path}:{s}-{t} {}::{} — {e}\n{}\n\n",
                        cx.ty,
                        sig.ident,
                        lines[s - 1..t].join("\n")
                    ));
                }
            }
        };
        for i in v {
            match i {
                syn::Item::Fn(f) => {
                    cx.ty.clear();
                    cx.me = "self_".into();
                    fun(&mut cx, &f.sig, &f.block, &f.attrs, f.sig.fn_token.span);
                }
                syn::Item::Impl(m) => {
                    let Type::Path(p) = &*m.self_ty else { continue };
                    if m.trait_.is_some() {
                        continue;
                    }
                    let k = last(&p.path);
                    cx.ty = cx.unique(None, &k);
                    cx.me = if cx.ty == "Gen" { "g" } else { "this" }.into();
                    for x in &m.items {
                        if let syn::ImplItem::Fn(f) = x {
                            fun(&mut cx, &f.sig, &f.block, &f.attrs, f.sig.fn_token.span);
                        }
                    }
                }
                syn::Item::Struct(s) => {
                    let r = (|| -> R<String> {
                        if !s.generics.params.is_empty() {
                            return no("generic struct", s);
                        }
                        let mut t =
                            format!("struct {} {{\n", cx.unique(None, &s.ident.to_string()));
                        for f in &s.fields {
                            let Some(n) = &f.ident else {
                                return no("tuple struct", s);
                            };
                            t.push_str(&format!(
                                "    {}: {}\n",
                                name(&n.to_string()),
                                cx.typ(&f.ty)?
                            ));
                        }
                        Ok(t + "}\n")
                    })();
                    match r {
                        Ok(t) => o.borrow_mut().push_str(&format!("\n{t}")),
                        Err(e) => todo.borrow_mut().push_str(&format!(
                            "### {path} struct {} — {e}\n{}\n\n",
                            s.ident,
                            s.to_token_stream()
                        )),
                    }
                }
                syn::Item::Const(c) => {
                    let r = cx.typ(&c.ty).and_then(|t| {
                        Ok(format!("const {}: {t} = {}\n", c.ident, cx.expr(&c.expr)?))
                    });
                    match r {
                        Ok(t) => o.borrow_mut().push_str(&format!("\n{t}")),
                        Err(e) => todo
                            .borrow_mut()
                            .push_str(&format!("### {path} const {} — {e}\n", c.ident)),
                    }
                }
                syn::Item::Enum(e) => {
                    let r = (|| -> R<String> {
                        let mut t = format!(
                            "@derive(Copy, Eq)\nenum {} {{\n",
                            cx.unique(None, &e.ident.to_string())
                        );
                        for v in &e.variants {
                            let n = v.ident.to_string();
                            match &v.fields {
                                syn::Fields::Unit => t.push_str(&format!("    {n}\n")),
                                syn::Fields::Named(f) => {
                                    let x = f
                                        .named
                                        .iter()
                                        .map(|f| {
                                            Ok(format!(
                                                "{}: {}",
                                                f.ident.as_ref().unwrap(),
                                                cx.typ(&f.ty)?
                                            ))
                                        })
                                        .collect::<R<Vec<_>>>()?;
                                    t.push_str(&format!("    {n} {{ {} }}\n", x.join(", ")));
                                }
                                syn::Fields::Unnamed(f) => {
                                    let ns = cx.tuple[&(e.ident.to_string(), n.clone())].clone();
                                    let x = f
                                        .unnamed
                                        .iter()
                                        .zip(ns)
                                        .map(|(f, k)| Ok(format!("{k}: {}", cx.typ(&f.ty)?)))
                                        .collect::<R<Vec<_>>>()?;
                                    t.push_str(&format!("    {n} {{ {} }}\n", x.join(", ")));
                                }
                            }
                        }
                        Ok(t + "}\n")
                    })();
                    match r {
                        Ok(t) => o.borrow_mut().push_str(&format!("\n{t}")),
                        Err(x) => todo.borrow_mut().push_str(&format!(
                            "### {path} enum {} — {x}\n{}\n\n",
                            e.ident,
                            e.to_token_stream()
                        )),
                    }
                }
                _ => {}
            }
        }
        let n = path
            .split("/src/")
            .last()
            .unwrap()
            .trim_end_matches(".rs")
            .replace('/', "_");
        std::fs::write(
            format!("{out}/{n}.blood"),
            format!("namespace ampere_spirv\n{}", o.borrow()),
        )
        .unwrap();
    }
    std::fs::write(format!("{out}/TODO.md"), todo.into_inner()).unwrap();
    println!("translated {ok}, by hand {bad}");
    let mut w: Vec<_> = why.into_iter().collect();
    w.sort_by_key(|x| std::cmp::Reverse(x.1));
    for (k, n) in w {
        println!("{n:5} {k}");
    }
}
fn _unused(_: TokenStream) {}
