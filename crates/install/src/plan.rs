//! What to install: the requested packages and the staged packages they need, in
//! dependency order, checked for conflicts.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fmt;

use indexmap::IndexMap;

use debbuild_rs_common::deb822::{Stanza, state_of};
use debbuild_rs_common::relation::{Relation, show_alternatives};
use debbuild_rs_common::{Error, Result};

use crate::db::{Database, is_absent_state, status_relations};
use crate::staged::Package;

/// Post-order DFS over the sorted names; cycles are broken where they are found, as
/// dpkg does.
fn visit(
    n: &str,
    selected: &HashMap<String, Vec<String>>,
    seen: &mut BTreeSet<String>,
    order: &mut Vec<String>,
) {
    if !seen.insert(n.to_owned()) {
        return;
    }
    let mut deps: Vec<&String> = selected.get(n).map_or_default(|d| d.iter().collect());
    deps.sort();
    for d in deps {
        visit(d, selected, seen, order);
    }
    order.push(n.to_owned());
}

/// The staged packages answering to each name: (package, the version it answers with;
/// None for an unversioned Provides), in stage order.
type Answers<'a> = HashMap<&'a str, Vec<(&'a str, Option<&'a str>)>>;

/// Append to `cands` the staged packages that satisfy `rel` and are not in it yet: the
/// one of that name if its version matches, then the ones providing it with a matching
/// version, in stage order.
fn staged_candidates(answers: &Answers<'_>, rel: &Relation, cands: &mut Vec<String>) -> Result<()> {
    let mut found: Vec<&str> = Vec::new();
    for (name, version) in answers.get(rel.name.as_str()).map_or_default(Vec::as_slice) {
        if rel.matches(*version)? {
            if *name == rel.name {
                found.insert(0, name);
            } else {
                found.push(name);
            }
        }
    }
    for f in found {
        if !cands.iter().any(|c| c == f) {
            cands.push(f.to_owned());
        }
    }
    Ok(())
}

/// Why a package is in the plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reason {
    /// It was named on the command line.
    Requested,
    /// It was chosen for a dependency of another planned package.
    Needed {
        /// The package depending on it.
        by: String,
        /// `Pre-Depends` or `Depends`.
        field: &'static str,
        /// The alternatives of the relation, as written in the field.
        relation: String,
    },
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Reason::Requested => f.write_str("requested"),
            Reason::Needed {
                by,
                field,
                relation,
            } => write!(f, "needed by {by} ({field}: {relation})"),
        }
    }
}

/// The planned packages, in dependency order, and why each one is planned.
pub struct Plan<'a> {
    pub packages: Vec<&'a Package>,
    /// Package -> its reasons: `Requested` first, then the dependencies in the order
    /// they were followed.
    pub reasons: Reasons,
}

/// Selected package -> the staged packages chosen for its dependencies.
type Selection = HashMap<String, Vec<String>>;

/// Planned package -> why it is planned.
type Reasons = HashMap<String, Vec<Reason>>;

/// A relation of the planned package `by` with several staged alternatives.
struct Open {
    by: String,
    field: &'static str,
    relation: String,
    /// The staged alternatives, two or more, in the order of the relation.
    first: String,
    rest: Vec<String>,
}

impl Open {
    fn cands(&self) -> impl Iterator<Item = &String> {
        std::iter::once(&self.first).chain(&self.rest)
    }
}

/// How a dependency is satisfied.
enum Resolved {
    /// By an installed package the plan keeps.
    Installed,
    /// By nothing.
    Missing,
    /// By this staged package.
    One(String),
    /// By any of these staged packages: the first one and the others.
    Open(String, Vec<String>),
}

/// What the selection reads.
struct Ctx<'a> {
    db: &'a Database,
    staged: &'a IndexMap<String, Package>,
    answers: &'a Answers<'a>,
    installed: &'a Installed,
}

/// The staged packages as the conflict checks see them; None for an invalid field,
/// which `check_relations` reports if the package stays planned.
type Sides = HashMap<String, Option<Side>>;

/// Add to `sides` the staged packages `names` it lacks.
fn fill_sides<'n>(ctx: &Ctx<'_>, sides: &mut Sides, names: impl IntoIterator<Item = &'n str>) {
    for n in names {
        if !sides.contains_key(n) {
            let side = ctx.staged.get(n).and_then(|p| Side::planned(p).ok());
            sides.insert(n.to_owned(), side);
        }
    }
}

/// How the alternatives `alts` are satisfied. A staged alternative already installed
/// comes from the stage, as from a pinned repository, even if the plan holds another
/// one; otherwise an installed alternative will do, unless named in `replaced`: the
/// plan installs another version of it; otherwise a staged one is installed.
fn resolve(ctx: &Ctx<'_>, replaced: &BTreeSet<String>, alts: &[Relation]) -> Result<Resolved> {
    let mut cands = Vec::new();
    for a in alts {
        staged_candidates(ctx.answers, a, &mut cands)?;
    }
    if let Some(c) = cands.iter().find(|c| ctx.db.installed(c).is_some()) {
        return Ok(Resolved::One(c.clone()));
    }
    let skip = |n: &str| replaced.contains(n);
    for a in alts {
        if ctx.db.provider_except(a, &skip)?.is_some() {
            return Ok(Resolved::Installed);
        }
    }
    Ok(match cands.as_slice() {
        [] => Resolved::Missing,
        [one] => Resolved::One(one.clone()),
        [first, rest @ ..] => Resolved::Open(first.clone(), rest.to_vec()),
    })
}

/// `c` and the staged packages it surely needs, through dependencies that resolve to
/// one staged package, less the ones in `reasons`; None for an invalid field.
fn surely_needed(
    ctx: &Ctx<'_>,
    replaced: &BTreeSet<String>,
    reasons: &Reasons,
    c: &str,
) -> Option<Vec<String>> {
    let mut out = vec![c.to_owned()];
    let mut todo = VecDeque::from([c.to_owned()]);
    while let Some(n) = todo.pop_front() {
        let pkg = ctx.staged.get(&n)?;
        for field in ["Pre-Depends", "Depends"] {
            for alts in pkg.relations(field).ok()? {
                if let Resolved::One(x) = resolve(ctx, replaced, &alts).ok()?
                    && !reasons.contains_key(&x)
                    && !out.contains(&x)
                {
                    out.push(x.clone());
                    todo.push_back(x);
                }
            }
        }
    }
    Some(out)
}

/// Record that the planned package `by` needs the staged package `c`, and follow it.
fn need(
    selected: &mut Selection,
    reasons: &mut Reasons,
    todo: &mut VecDeque<String>,
    by: &str,
    c: String,
    why: Reason,
) {
    let r = reasons.entry(c.clone()).or_default();
    if !r.contains(&why) {
        r.push(why);
    }
    selected.entry(by.to_owned()).or_default().push(c.clone());
    todo.push_back(c);
}

/// The alternative to take for the open relation `o`, and whether the plan already
/// holds it. One it holds, if any. Otherwise, among the alternatives that bring no
/// conflict into the plan so far, with the staged packages they surely need (all of
/// them if each one does): one in `prefer`, else the one most other open relations
/// list, the first one on a tie.
fn settle(
    ctx: &Ctx<'_>,
    sides: &mut Sides,
    replaced: &BTreeSet<String>,
    prefer: &BTreeSet<String>,
    reasons: &Reasons,
    open: &VecDeque<Open>,
    o: &Open,
) -> (String, bool) {
    if let Some(c) = o.cands().find(|c| reasons.contains_key(*c)) {
        return (c.clone(), true);
    }
    let closures: Vec<(&String, Option<Vec<String>>)> = o
        .cands()
        .map(|c| (c, surely_needed(ctx, replaced, reasons, c)))
        .collect();
    fill_sides(ctx, sides, reasons.keys().map(String::as_str));
    for (_, closure) in &closures {
        fill_sides(ctx, sides, closure.iter().flatten().map(String::as_str));
    }
    let held: Vec<&Side> = reasons
        .keys()
        .filter_map(|n| sides.get(n).and_then(Option::as_ref))
        .collect();
    // An invalid field or version in an alternative or the packages it surely needs
    // passes it over. In the packages held so far, an invalid field leaves that package
    // out and an invalid version turns the filter off. check_relations and the final
    // conflict check report them if the package stays planned.
    let mut viable: Vec<&String> = match conflict_hits(ctx.installed, &held) {
        Ok(before) => closures
            .iter()
            .filter(|(_, closure)| {
                let Some(closure) = closure else {
                    return false;
                };
                let Some(more) = closure
                    .iter()
                    .map(|n| sides.get(n).and_then(Option::as_ref))
                    .collect::<Option<Vec<&Side>>>()
                else {
                    return false;
                };
                let with: Vec<&Side> = held.iter().copied().chain(more).collect();
                conflict_hits(ctx.installed, &with).is_ok_and(|h| h.is_subset(&before))
            })
            .map(|(c, _)| *c)
            .collect(),
        Err(_) => Vec::new(),
    };
    if viable.is_empty() {
        viable = o.cands().collect();
    }
    if let Some(c) = viable.iter().find(|c| prefer.contains(**c)) {
        return ((*c).clone(), false);
    }
    let listed = |c: &String| open.iter().filter(|r| r.cands().any(|x| x == c)).count();
    let (taken, _) = viable
        .into_iter()
        .fold((&o.first, None), |(taken, most), c| {
            let n = listed(c);
            if most.is_none_or(|m| n > m) {
                (c, Some(n))
            } else {
                (taken, most)
            }
        });
    (taken.clone(), false)
}

/// An open relation settled without the plan holding any of its alternatives.
struct Fallback {
    taken: String,
    cands: Vec<String>,
}

/// What one selection found.
struct Selected {
    /// Selected package -> the staged packages chosen for its dependencies.
    selection: Selection,
    reasons: Reasons,
    /// The dependencies nothing satisfies.
    missing: Vec<String>,
    fallbacks: Vec<Fallback>,
}

/// The requested packages and the staged packages they need. An installed package
/// named in `replaced` does not satisfy a dependency: the plan installs another version
/// of it. An open relation takes, among its alternatives that bring no conflict, one in
/// `prefer` before any other.
fn select(
    ctx: &Ctx<'_>,
    sides: &mut Sides,
    requested: &[String],
    replaced: &BTreeSet<String>,
    prefer: &BTreeSet<String>,
) -> Result<Selected> {
    let mut selected: Selection = HashMap::new();
    let mut reasons: Reasons = HashMap::new();
    for name in requested {
        reasons.insert(name.clone(), vec![Reason::Requested]);
    }
    let mut missing: Vec<String> = Vec::new();
    let mut fallbacks = Vec::new();
    let mut todo: VecDeque<String> = requested.iter().cloned().collect();
    // Relations with several staged alternatives, none of them installed: they are
    // settled once everything else is followed.
    let mut open: VecDeque<Open> = VecDeque::new();
    loop {
        while let Some(name) = todo.pop_front() {
            if selected.contains_key(&name) {
                continue;
            }
            let Some(pkg) = ctx.staged.get(&name) else {
                return Err(Error::new(format!("{name} is not staged")));
            };
            selected.insert(name.clone(), Vec::new());
            // Pre-Depends, then Depends, as Package::depends() gives them.
            let mut relations = Vec::new();
            for field in ["Pre-Depends", "Depends"] {
                for alts in pkg.relations(field)? {
                    relations.push((field, alts));
                }
            }
            for (field, alts) in relations {
                let c = match resolve(ctx, replaced, &alts)? {
                    Resolved::Installed => continue,
                    Resolved::Missing => {
                        missing.push(format!("{name}: {}", show_alternatives(&alts)));
                        continue;
                    }
                    Resolved::One(c) => c,
                    Resolved::Open(first, rest) => {
                        open.push_back(Open {
                            by: name.clone(),
                            field,
                            relation: show_alternatives(&alts),
                            first,
                            rest,
                        });
                        continue;
                    }
                };
                let why = Reason::Needed {
                    by: name.clone(),
                    field,
                    relation: show_alternatives(&alts),
                };
                need(&mut selected, &mut reasons, &mut todo, &name, c, why);
            }
        }
        // One relation at a time: an alternative taken without the plan holding it may
        // settle the next ones.
        let Some(o) = open.pop_front() else {
            break;
        };
        let (c, held) = settle(ctx, sides, replaced, prefer, &reasons, &open, &o);
        if !held {
            fallbacks.push(Fallback {
                taken: c.clone(),
                cands: o.cands().cloned().collect(),
            });
        }
        let why = Reason::Needed {
            by: o.by.clone(),
            field: o.field,
            relation: o.relation,
        };
        need(&mut selected, &mut reasons, &mut todo, &o.by, c, why);
    }
    Ok(Selected {
        selection: selected,
        reasons,
        missing,
        fallbacks,
    })
}

/// Requested packages and the staged packages they need, in dependency order, with
/// why each one is planned.
///
/// Every dependency (Pre-Depends, Depends) of a planned package holds once the plan is
/// installed: it is satisfied by a planned package at its staged version, or by an
/// installed package the plan does not replace, at its installed version; directly or
/// through a Provides, versioned or not.
///
/// # Errors
/// A package is not staged, a dependency cannot be satisfied, a Multi-Arch: same
/// package is selected, a relationship field is invalid, or packages conflict.
pub fn plan<'a>(
    db: &Database,
    staged: &'a IndexMap<String, Package>,
    requested: &[String],
) -> Result<Plan<'a>> {
    let mut answers: Answers<'_> = HashMap::new();
    for p in staged.values() {
        answers
            .entry(p.name.as_str())
            .or_default()
            .push((p.name.as_str(), Some(p.version())));
    }
    let provides: Vec<(&str, Vec<Relation>)> = staged
        .values()
        .map(|p| Ok((p.name.as_str(), p.provides()?)))
        .collect::<Result<_>>()?;
    for (name, provs) in &provides {
        for prov in provs {
            answers
                .entry(prov.name.as_str())
                .or_default()
                .push((name, prov.version.as_deref()));
        }
    }

    for name in requested {
        if !staged.contains_key(name) {
            return Err(Error::new(format!("{name} is not staged")));
        }
    }
    let installed = Installed::load(db)?;
    let ctx = Ctx {
        db,
        staged,
        answers: &answers,
        installed: &installed,
    };
    let mut sides = Sides::new();
    // The installed version of a selected package does not count, since the plan
    // replaces it: select again, without the installed versions of the packages
    // selected so far, until no new package is selected.
    //
    // An open relation is settled before the ones queued after it, which may plan
    // another of its alternatives: select again, preferring the alternatives the plan
    // ended up holding anyway, until there is no new one. A preferred alternative stays
    // preferred; when a relation lists several, the first one is taken.
    let mut replaced: BTreeSet<String> = requested.iter().cloned().collect();
    let mut prefer: BTreeSet<String> = BTreeSet::new();
    let (selected, reasons) = loop {
        let s = select(&ctx, &mut sides, requested, &replaced, &prefer)?;
        let mut preferred = false;
        for f in &s.fallbacks {
            for c in &f.cands {
                if *c != f.taken && s.reasons.contains_key(c) {
                    preferred |= prefer.insert(c.clone());
                }
            }
        }
        if preferred {
            continue;
        }
        if s.selection.keys().all(|n| replaced.contains(n)) {
            if !s.missing.is_empty() {
                return Err(Error::new(format!(
                    "unsatisfied dependencies:\n  {}",
                    s.missing.join("\n  ")
                )));
            }
            break (s.selection, s.reasons);
        }
        replaced.extend(s.selection.into_keys());
    };
    let multiarch: BTreeSet<&String> = selected
        .keys()
        .filter(|n| {
            staged
                .get(*n)
                .and_then(|p| p.control.get("Multi-Arch"))
                .is_some_and(|m| m == "same")
        })
        .collect();
    if !multiarch.is_empty() {
        let names: Vec<&str> = multiarch.into_iter().map(String::as_str).collect();
        return Err(Error::new(format!(
            "Multi-Arch: same packages are not supported: {}",
            names.join(" ")
        )));
    }

    let mut names: Vec<&String> = selected.keys().collect();
    names.sort();
    let mut order = Vec::new();
    let mut seen = BTreeSet::new();
    for n in names {
        visit(n, &selected, &mut seen, &mut order);
    }
    let pkgs: Vec<&Package> = order.iter().filter_map(|n| staged.get(n)).collect();
    // dpkg -i refuses a package with an invalid relationship field, used or not.
    for p in &pkgs {
        p.check_relations()?;
    }
    check_conflicts(&installed, &pkgs)?;
    Ok(Plan {
        packages: pkgs,
        reasons,
    })
}

/// A planned or installed package, as the Conflicts and Breaks checks see it.
struct Side {
    name: String,
    version: Option<String>,
    /// Its Provides: (name, version; None if unversioned).
    provides: Vec<(String, Option<String>)>,
    /// Its Conflicts and Breaks: (field, relation).
    against: Vec<(&'static str, Relation)>,
}

impl Side {
    fn new(
        name: &str,
        version: Option<&str>,
        relations: impl Fn(&str) -> Result<Vec<Vec<Relation>>>,
    ) -> Result<Side> {
        let provides = relations("Provides")?
            .into_iter()
            .filter_map(|alts| alts.into_iter().next())
            .map(|r| (r.name, r.version))
            .collect();
        let mut against = Vec::new();
        for kind in ["Conflicts", "Breaks"] {
            for alts in relations(kind)? {
                for rel in alts {
                    against.push((kind, rel));
                }
            }
        }
        Ok(Side {
            name: name.to_owned(),
            version: version.map(str::to_owned),
            provides,
            against,
        })
    }

    /// A planned package, with the fields of its control file.
    fn planned(p: &Package) -> Result<Side> {
        Side::new(
            &p.name,
            p.control.get("Version").map(String::as_str),
            |field| p.relations(field),
        )
    }
}

/// The packages on disk, as the conflict checks see them, with the fields of the
/// status file.
struct Installed {
    sides: Vec<Side>,
    /// Name -> the packages answering to it: (index in `sides`, the version it answers
    /// with; None for an unversioned Provides).
    answers: HashMap<String, Vec<(usize, Option<String>)>>,
    /// Name -> the packages whose Conflicts or Breaks name it, as indexes in `sides`.
    against: HashMap<String, BTreeSet<usize>>,
}

impl Installed {
    fn load(db: &Database) -> Result<Installed> {
        let mut on_disk: IndexMap<String, &Stanza> = IndexMap::new();
        for s in db.status.values() {
            if !is_absent_state(state_of(Some(s))) {
                on_disk.insert(s.get("Package").cloned().unwrap_or_default(), s);
            }
        }
        let sides: Vec<Side> = on_disk
            .iter()
            .map(|(name, s)| {
                Side::new(name, s.get("Version").map(String::as_str), |field| {
                    status_relations(s, field)
                })
            })
            .collect::<Result<_>>()?;
        let mut answers: HashMap<String, Vec<(usize, Option<String>)>> = HashMap::new();
        let mut against: HashMap<String, BTreeSet<usize>> = HashMap::new();
        for (i, s) in sides.iter().enumerate() {
            answers
                .entry(s.name.clone())
                .or_default()
                .push((i, s.version.clone()));
            for (name, version) in &s.provides {
                answers
                    .entry(name.clone())
                    .or_default()
                    .push((i, version.clone()));
            }
            for (_, rel) in &s.against {
                against.entry(rel.name.clone()).or_default().insert(i);
            }
        }
        Ok(Installed {
            sides,
            answers,
            against,
        })
    }
}

/// Fail on Conflicts or Breaks between the planned packages and the ones on disk after
/// the plan.
///
/// # Errors
/// The conflicts found, or an invalid field.
fn check_conflicts(installed: &Installed, pkgs: &[&Package]) -> Result<()> {
    let planned: Vec<Side> = pkgs
        .iter()
        .map(|p| Side::planned(p))
        .collect::<Result<_>>()?;
    let hits = conflict_hits(installed, &planned.iter().collect::<Vec<_>>())?;
    if hits.is_empty() {
        Ok(())
    } else {
        let hits: Vec<String> = hits.into_iter().collect();
        Err(Error::new(format!(
            "conflicting packages:\n  {}",
            hits.join("\n  ")
        )))
    }
}

/// The line reporting that `a`, by its relation `rel` of the field `kind`, conflicts
/// with or breaks `b`.
fn hit(a: &Side, kind: &str, rel: &Relation, b: &Side) -> String {
    let cond = match (&rel.op, &rel.version) {
        (Some(op), Some(v)) => format!(" ({} {v})", op.as_str()),
        _ => String::new(),
    };
    format!(
        "{} {} {}{cond}: {} {}",
        a.name,
        kind.to_lowercase(),
        rel.name,
        b.name,
        b.version.as_deref().unwrap_or("None")
    )
}

/// The Conflicts and Breaks between the `planned` packages and the ones on disk after
/// the plan: the `planned` ones and the `installed` ones they do not replace. One line
/// each.
fn conflict_hits(installed: &Installed, planned: &[&Side]) -> Result<BTreeSet<String>> {
    let names: BTreeSet<&str> = planned.iter().map(|s| s.name.as_str()).collect();
    let kept = |i: &usize| {
        installed
            .sides
            .get(*i)
            .filter(|s| !names.contains(s.name.as_str()))
    };
    // Name -> the planned packages answering to it, with the version they answer with
    // (None for an unversioned Provides).
    let mut answers: HashMap<&str, Vec<(&Side, Option<&str>)>> = HashMap::new();
    for s in planned {
        answers
            .entry(s.name.as_str())
            .or_default()
            .push((s, s.version.as_deref()));
        for (name, version) in &s.provides {
            answers
                .entry(name.as_str())
                .or_default()
                .push((s, version.as_deref()));
        }
    }
    let mut hits: BTreeSet<String> = BTreeSet::new();
    // dpkg lets a package conflict with itself or with what it provides.
    for a in planned {
        for (kind, rel) in &a.against {
            for &(b, version) in answers.get(rel.name.as_str()).map_or_default(Vec::as_slice) {
                if b.name != a.name && rel.matches(version)? {
                    hits.insert(hit(a, kind, rel, b));
                }
            }
            for (i, version) in installed
                .answers
                .get(&rel.name)
                .map_or_default(Vec::as_slice)
            {
                if let Some(b) = kept(i)
                    && b.name != a.name
                    && rel.matches(version.as_deref())?
                {
                    hits.insert(hit(a, kind, rel, b));
                }
            }
        }
    }
    for (name, bs) in &answers {
        for i in installed.against.get(*name).into_iter().flatten() {
            let Some(a) = kept(i) else {
                continue;
            };
            for (kind, rel) in a.against.iter().filter(|(_, r)| r.name == *name) {
                for &(b, version) in bs {
                    if b.name != a.name && rel.matches(version)? {
                        hits.insert(hit(a, kind, rel, b));
                    }
                }
            }
        }
    }
    Ok(hits)
}
