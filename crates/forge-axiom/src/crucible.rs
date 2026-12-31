//! Deterministic synthesis for pure AXIR byte expressions. Cells contain
//! *all* 256 results. No flags are live at this boundary. Load the operand
//! once even for a constant result so volatile reads remain observable.
use super::*;
pub mod pair;
use std::{
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Verification {
    #[default]
    Domain,
    Cpu,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Objective {
    #[default]
    Balanced,
    Speed,
    Size,
}
type Cost = (u32, u32);
impl Objective {
    fn rank(self, (cycles, bytes): Cost) -> (u32, u32) {
        match self {
            Self::Speed => (cycles, bytes),
            Self::Size => (bytes, cycles),
            Self::Balanced => (cycles + bytes, cycles),
        }
    }
    fn beats(self, new: Cost, original: Cost) -> bool {
        match self {
            Self::Balanced => new != original && new.0 <= original.0 && new.1 <= original.1,
            _ => self.rank(new) < self.rank(original),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Limits {
    pub window: usize,
    pub length: usize,
    pub cache: Option<PathBuf>,
    pub max_states: usize,
    pub max_ms: Option<u64>,
    pub exhaustive: bool,
    pub workers: usize,
    pub verification: Verification,
    pub objective: Objective,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            window: 128,
            length: 4,
            cache: None,
            max_states: 65536,
            max_ms: None,
            exhaustive: false,
            workers: 1,
            verification: Verification::Domain,
            objective: Objective::Balanced,
        }
    }
}

// One clock per job. A disk hit is subject to the same verification deadline
// as a fresh candidate, including the cache lookup and any CPU oracle.
#[derive(Clone, Copy)]
struct Deadline(Option<Instant>);
impl Deadline {
    fn new(limits: &Limits) -> Self {
        Self(
            limits
                .max_ms
                .and_then(|ms| Instant::now().checked_add(std::time::Duration::from_millis(ms))),
        )
    }
    fn expired(self) -> bool {
        self.0.is_some_and(|end| Instant::now() >= end)
    }
}
fn cached<T: serde::de::DeserializeOwned>(path: &Path) -> Option<T> {
    use std::io::Read;
    const SIZE: u64 = 16384;
    let m = fs::symlink_metadata(path).ok()?;
    if !m.is_file() || m.len() > SIZE {
        return None;
    }
    let mut data = Vec::with_capacity(m.len() as usize);
    fs::File::open(path)
        .ok()?
        .take(SIZE + 1)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > SIZE as usize {
        return None;
    }
    serde_json::from_slice(&data).ok()
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Job {
    work: usize,
    alr: bool,
    ops: Vec<Step>,
}
impl Job {
    fn new(work: usize, policy: Policy, ops: Vec<Step>) -> Self {
        Self {
            work,
            alr: policy.allows(0x4b, false, false, false),
            ops,
        }
    }
    fn cache(&self, limits: &Limits) -> Option<PathBuf> {
        // A semantic certificate cannot prove that a previous search exhausted
        // this grammar. Re-enumerate in exhaustive mode.
        if limits.exhaustive {
            return None;
        }
        let dir = limits.cache.as_ref()?;
        let key = format!(
            "crucible3:{self:?}:{}:{}:{}:{:?}:{:?}",
            limits.length,
            limits.max_states,
            limits.exhaustive,
            limits.objective,
            limits.verification
        );
        let hash = key.bytes().fold(0xcbf29ce484222325u64, |h, b| {
            (h ^ b as u64).wrapping_mul(0x100000001b3)
        });
        Some(dir.join(format!("rule-{hash:016x}.json")))
    }
    fn permitted(&self, limits: &Limits) -> bool {
        self.ops.len() <= limits.window.min(128)
            && self.work > 0
            && limits.max_states > 0
            && limits.max_ms != Some(0)
    }
    fn solve(&self, limits: &Limits) -> (Option<Proof>, bool) {
        if !self.permitted(limits) {
            return (None, false);
        }
        let clock = Deadline::new(limits);
        let file = self.cache(limits);
        if let Some(p) = &file
            && let Some(proof) = cached::<Proof>(p)
            && proof.valid(self, limits, clock)
            && proof.in_alphabet(self)
        {
            return if clock.expired() {
                (None, false)
            } else {
                (Some(proof), true)
            };
        }
        if clock.expired() {
            return (None, false);
        }
        let proof = bounded(self, limits, clock);
        if let (Some(p), Some(proof)) = (file, &proof) {
            save(&p, proof)
        }
        if clock.expired() {
            return (None, false);
        }
        (proof, false)
    }
}
// Write a distinct file then replace the directory entry. A hard link or
// symlink in the cache cannot make a rule write truncate its destination.
fn save(path: &Path, proof: &impl Serialize) {
    use std::{
        io::Write,
        sync::atomic::{AtomicUsize, Ordering},
    };
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let Some(parent) = path.parent() else { return };
    if fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = path.with_extension(format!(
        "{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if let Ok(mut f) = fs::File::create_new(&tmp) {
        let ok = serde_json::to_writer(&mut f, proof).is_ok() && f.flush().is_ok();
        drop(f);
        if !ok || fs::rename(&tmp, path).is_err() {
            let _ = fs::remove_file(tmp);
        }
    }
}

#[derive(Default)]
pub(crate) struct Engine {
    pub limits: Limits,
    pairs: pair::Cache,
    memo: BTreeMap<Job, Option<Proof>>,
    prepared: BTreeMap<Job, (Option<Proof>, bool)>,
    pub hits: usize,
}
impl Engine {
    pub(crate) fn new(limits: Limits) -> Self {
        Self {
            limits,
            ..Default::default()
        }
    }
    fn run(&mut self, job: Job) -> Option<Proof> {
        if !job.permitted(&self.limits) {
            return None;
        }
        if let Some(hit) = self.memo.get(&job) {
            self.hits += 1;
            return hit.clone();
        }
        let (proof, hit) = self
            .prepared
            .remove(&job)
            .unwrap_or_else(|| job.solve(&self.limits));
        self.hits += usize::from(hit);
        if self.memo.len() < 4096 {
            self.memo.insert(job, proof.clone());
        }
        proof
    }
    // Only independent windows run in parallel. Each has the same work budget
    // as a serial compile. Final code emission and all choices stay ordered.
    pub(crate) fn prepare(&mut self, ir: &Ir, explicit: Option<usize>) {
        let workers = self.limits.workers.min(32);
        if workers < 2 || explicit == Some(0) {
            return;
        }
        let mut jobs = BTreeSet::new();
        for routine in &ir.routines {
            let work = work_for(explicit, routine.opt);
            if routine.opt == Opt::O0 || work == 0 {
                continue;
            }
            let policy = routine
                .attrs
                .get("opcodes")
                .and_then(|s| s.parse().ok())
                .unwrap_or(ir.config.policy);
            collect(&routine.body, &mut |v| {
                let mut ops = vec![];
                if jobs.len() < 4096 && flatten(v, &mut ops).is_some() && ops.len() >= 2 {
                    jobs.insert(Job::new(work, policy, ops));
                }
            });
        }
        if jobs.len() < 2 {
            return;
        }
        let limits = &self.limits;
        let jobs = Vec::from_iter(jobs);
        let lanes = workers.min(jobs.len());
        std::thread::scope(|scope| {
            let mut threads = vec![];
            for id in 0..lanes {
                let items = jobs.iter().skip(id).step_by(lanes);
                // A resource-constrained host may refuse threads. Any missed
                // work will run synchronously on first use.
                if let Ok(t) = std::thread::Builder::new()
                    .name(format!("crucible-{id}"))
                    .spawn_scoped(scope, move || {
                        items
                            .map(|j| (j.clone(), j.solve(limits)))
                            .collect::<Vec<_>>()
                    })
                {
                    threads.push(t)
                }
            }
            for t in threads {
                if let Ok(results) = t.join() {
                    self.prepared.extend(results);
                }
            }
        });
    }
}
pub(crate) fn work_for(explicit: Option<usize>, opt: Opt) -> usize {
    explicit.unwrap_or(match opt {
        Opt::Omax => 16384,
        Opt::O3 => 256,
        _ => 0,
    })
}

fn collect(actions: &[Action], f: &mut impl FnMut(&Value)) {
    for a in actions {
        match &a.effect {
            Effect::Write(_, _, v) | Effect::Return(Some(v)) => f(v),
            Effect::Call(_, args) => args.iter().for_each(&mut *f),
            Effect::If(_, a, b) => {
                collect(a, f);
                collect(b, f)
            }
            Effect::Match(v, arms, b) => {
                f(v);
                for (_, body) in arms {
                    collect(body, f)
                }
                collect(b, f)
            }
            Effect::Loop(_, b) => collect(b, f),
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub enum Step {
    And(u8),
    Or(u8),
    Xor(u8),
    Shl,
    Shr,
    Add(u8),
    Sub(u8),
    Set(u8),
    Alr(u8),
}
impl Step {
    pub fn asm(self) -> String {
        match self {
            Self::Shl => "asl a".into(),
            Self::Shr => "lsr a".into(),
            Self::Alr(n) => format!("alr #{n}"),
            Self::And(n) => format!("and #{n}"),
            Self::Or(n) => format!("ora #{n}"),
            Self::Xor(n) => format!("eor #{n}"),
            Self::Set(n) => format!("lda #{n}"),
            Self::Add(n) => format!("clc;adc #{n}"),
            Self::Sub(n) => format!("sec;sbc #{n}"),
        }
    }
    fn apply(self, x: u8) -> u8 {
        match self {
            Self::Shl => x << 1,
            Self::Shr => x >> 1,
            Self::Alr(n) => (x & n) >> 1,
            Self::And(n) => x & n,
            Self::Or(n) => x | n,
            Self::Xor(n) => x ^ n,
            Self::Set(n) => n,
            Self::Add(n) => x.wrapping_add(n),
            Self::Sub(n) => x.wrapping_sub(n),
        }
    }
    fn cost(self) -> (u32, u32) {
        match self {
            Self::Shl | Self::Shr => (2, 1),
            Self::Add(_) | Self::Sub(_) => (4, 3),
            _ => (2, 2),
        }
    }
}
pub fn cost(steps: &[Step]) -> (u32, u32) {
    steps
        .iter()
        .map(|s| s.cost())
        .fold((0, 0), |(a, b), (c, d)| (a + c, b + d))
}
fn flatten<'a>(v: &'a Value, ops: &mut Vec<Step>) -> Option<&'a str> {
    if v.ty != Ty::U8 {
        return None;
    }
    match &v.node {
        Node::Read(n, None) => Some(n),
        Node::Binary(op, a, b) => {
            let k = b.imm()? as u8;
            let n = flatten(a, ops)?;
            match op.as_str() {
                "&" => ops.push(Step::And(k)),
                "|" => ops.push(Step::Or(k)),
                "^" => ops.push(Step::Xor(k)),
                "+%" => ops.push(Step::Add(k)),
                "-%" => ops.push(Step::Sub(k)),
                "<<" => ops.extend(std::iter::repeat_n(Step::Shl, k as usize)),
                ">>" => ops.extend(std::iter::repeat_n(Step::Shr, k as usize)),
                _ => return None,
            }
            Some(n)
        }
        Node::Convert(op, a) if op == "~" => {
            let n = flatten(a, ops)?;
            ops.push(Step::Xor(255));
            Some(n)
        }
        _ => None,
    }
}
fn reference(v: &Value, x: i32) -> Option<i32> {
    match &v.node {
        Node::Read(_, None) => Some(x),
        Node::Binary(o, a, b) => {
            lower::fold(Ty::U8, o, reference(a, x)?, b.imm()?, Span::default()).ok()
        }
        Node::Convert(op, a) if op == "~" => Some(255 - reference(a, x)?),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Proof {
    pub original: Vec<Step>,
    pub replacement: Vec<Step>,
    pub states: u32,
    pub candidates: usize,
    pub original_cost: Cost,
    pub replacement_cost: Cost,
    pub verification: Verification,
    pub objective: Objective,
    pub cpu_cases: u32,
}
impl Proof {
    fn in_alphabet(&self, job: &Job) -> bool {
        let goal = std::array::from_fn(|i| job.ops.iter().fold(i as u8, |x, s| s.apply(x)));
        let alphabet = alphabet(job, &goal);
        self.replacement.iter().all(|step| alphabet.contains(step))
    }
    fn valid(&self, job: &Job, limits: &Limits, clock: Deadline) -> bool {
        self.original == job.ops
            && self.states == 256
            && (self.candidates > 0 || self.replacement.is_empty())
            && !job.ops.is_empty()
            && !clock.expired()
            && self.candidates <= job.work.min(65536)
            && self.replacement.len() <= limits.length.min(8)
            && self.verification == limits.verification
            && self.objective == limits.objective
            && self.original_cost == cost(&job.ops)
            && self.replacement_cost == cost(&self.replacement)
            && limits
                .objective
                .beats(self.replacement_cost, self.original_cost)
            && (job.alr || !self.replacement.iter().any(|s| matches!(s, Step::Alr(_))))
            && verify(&job.ops, &self.replacement)
            && match self.verification {
                Verification::Domain => self.cpu_cases == 0,
                Verification::Cpu => {
                    self.cpu_cases == 1024 && check_machine(job, &self.replacement, clock)
                }
            }
    }
}

pub fn verify(steps: &[Step], candidate: &[Step]) -> bool {
    (0..=255u8).all(|x| {
        steps.iter().fold(x, |a, s| s.apply(a)) == candidate.iter().fold(x, |a, s| s.apply(a))
    })
}

// Run exactly the generated mnemonics through the native encoder and the
// independent instruction interpreter, including dummy fetches. There is no
// memory in this grammar. A read outside the code or a write fails the proof.
fn check_machine(job: &Job, replacement: &[Step], clock: Deadline) -> bool {
    use forge_isa::{Bus, Cpu};
    struct Window<'a> {
        code: &'a [u8],
        bad: bool,
    }
    impl Bus for Window<'_> {
        fn read(&mut self, addr: u16) -> u8 {
            let Some(x) = self.code.get(usize::from(addr.wrapping_sub(0x8000))) else {
                self.bad = true;
                return 0;
            };
            *x
        }
        fn write(&mut self, _addr: u16, _val: u8) {
            self.bad = true
        }
    }
    let config = Config {
        policy: if job.alr {
            Policy::Stable
        } else {
            Policy::Official
        },
        ..Default::default()
    };
    let mut program = String::from(".bank 0, $8000\nstart:\n");
    for &step in replacement {
        program.push_str(&step.asm().replace(';', "\n"));
        program.push('\n')
    }
    program.push_str("end_proof: rts\n.vectors end_proof,start,end_proof\n");
    let Ok(object) = forge_asm::assemble_generated("proof.ax", &program, &config) else {
        return false;
    };
    let Ok(image) = forge_asm::link_executable(&[object], &config) else {
        return false;
    };
    let (cycles, bytes) = cost(replacement);
    let end = 0x8000 + bytes as u16;
    if image.symbols.get("end_proof") != Some(&end) {
        return false;
    }
    let mut bus = Window {
        code: &image.rom[16..=16 + bytes as usize],
        bad: false,
    };
    for x in 0..=255u8 {
        if x % 32 == 0 && clock.expired() {
            return false;
        }
        let expected = job.ops.iter().fold(x, |a, s| s.apply(a));
        for status in [0x24, 0x25, 0x2c, 0x2d] {
            let mut cpu = Cpu {
                pc: 0x8000,
                a: x,
                x: 0x19,
                y: 0xee,
                s: 0xc4,
                p: status,
                halt: None,
            };
            let mut elapsed = 0;
            while cpu.pc < end && elapsed < cycles && !bus.bad && cpu.halt.is_none() {
                elapsed += u32::from(cpu.step(&mut bus).cycles);
            }
            if bus.bad
                || elapsed != cycles
                || cpu.halt.is_some()
                || cpu.pc != end
                || cpu.a != expected
                || cpu.s != 0xc4
                || cpu.x != 0x19
                || cpu.y != 0xee
                || (cpu.p ^ status) & 0x0c != 0
            {
                return false;
            }
        }
    }
    true
}

pub fn search(ops: &[Step], limit: usize) -> Option<Proof> {
    search_with(ops, limit, Policy::Official, &Limits::default())
}
pub fn search_with(ops: &[Step], limit: usize, policy: Policy, limits: &Limits) -> Option<Proof> {
    if ops.len() > limits.window.min(128)
        || ops.iter().any(|s| matches!(s, Step::Alr(_)))
            && !policy.allows(0x4b, false, false, false)
    {
        return None;
    }
    Job::new(limit, policy, ops.to_vec()).solve(limits).0
}
type Table = [u8; 256];
// The frontier keeps paths that cannot be discarded by cost dominance. A
// path that used more instructions might cost fewer bytes. Equal tables
// reached at different depths must also respect the remaining length.
#[derive(Clone, Copy)]
struct Score {
    count: usize,
    cycles: u32,
    bytes: u32,
}
impl Score {
    fn dominates(self, other: Self) -> bool {
        self.count <= other.count && self.cycles <= other.cycles && self.bytes <= other.bytes
    }
}
fn alphabet(job: &Job, goal: &Table) -> Vec<Step> {
    let ops = &job.ops;
    let mut vals = BTreeSet::from([
        0,
        1,
        255,
        goal[0],
        goal[255],
        goal[0] ^ goal[255],
        goal[0].wrapping_neg(),
    ]);
    for &op in ops {
        match op {
            Step::And(n)
            | Step::Or(n)
            | Step::Xor(n)
            | Step::Add(n)
            | Step::Sub(n)
            | Step::Set(n)
            | Step::Alr(n) => {
                vals.insert(n);
            }
            _ => {}
        }
    }
    let mut alphabet = vec![Step::Shl, Step::Shr];
    for &k in &vals {
        alphabet.extend([
            Step::And(k),
            Step::Or(k),
            Step::Xor(k),
            Step::Add(k),
            Step::Sub(k),
            Step::Set(k),
        ])
    }
    // ALR is an immediate AND then LSR A. Only generate it if policy permits
    // automatic use. In this grammar a right shift is necessary to move a
    // higher input bit down. The discarded flag outputs are never consumed.
    if job.alr && ops.iter().any(|s| matches!(s, Step::Shr | Step::Alr(_))) {
        vals.insert(goal[255] << 1);
        alphabet.extend(vals.into_iter().map(Step::Alr));
    }
    alphabet
}
fn bounded(job: &Job, limits: &Limits, clock: Deadline) -> Option<Proof> {
    let ops = &job.ops;
    if !job.permitted(limits) || ops.is_empty() {
        return None;
    }
    let id: Table = std::array::from_fn(|i| i as u8);
    let goal = id.map(|x| ops.iter().fold(x, |a, s| s.apply(a)));
    let alphabet = alphabet(job, &goal);
    let original = cost(ops);
    let objective = limits.objective;
    let length = limits.length.min(8);
    let mut best_cost = original;
    let mut best = None;
    let mut tried = 0usize;
    let mut frontier = HashMap::<Table, Vec<Score>>::new();
    let mut stored = 0usize;
    let mut todo = VecDeque::from([(id, Vec::<Step>::new(), (0, 0))]);
    'outer: while let Some((state, path, (c, b))) = todo.pop_front() {
        if state == goal {
            best_cost = (c, b);
            best = Some(path);
            continue;
        }
        let viable = |v: Cost, best: Cost| {
            objective.beats(v, original) && objective.rank(v) < objective.rank(best)
        };
        if path.len() >= length || !viable((c + 2, b + 1), best_cost) {
            continue;
        }
        for &step in &alphabet {
            if tried >= job.work.min(65536) {
                if limits.exhaustive {
                    return None;
                }
                break 'outer;
            }
            if tried.is_multiple_of(128) && clock.expired() {
                return None;
            }
            tried += 1;
            let (dc, db) = step.cost();
            let new_cost = (c + dc, b + db);
            if !viable(new_cost, best_cost) {
                continue;
            }
            let next = state.map(|x| step.apply(x));
            if next == goal {
                let mut replacement = path.clone();
                replacement.push(step);
                best_cost = new_cost;
                best = Some(replacement);
                continue;
            }
            if path.len() + 1 >= length || !viable((new_cost.0 + 2, new_cost.1 + 1), best_cost) {
                continue;
            }
            let score = Score {
                count: path.len() + 1,
                cycles: new_cost.0,
                bytes: new_cost.1,
            };
            if frontier
                .get(&next)
                .is_some_and(|scores| scores.iter().any(|v| v.dominates(score)))
            {
                continue;
            }
            if stored + todo.len() + 2 > limits.max_states {
                return None;
            }
            let scores = frontier.entry(next).or_default();
            let old = scores.len();
            scores.retain(|v| !score.dominates(*v));
            stored = stored + 1 - (old - scores.len());
            scores.push(score);
            let mut path = path.clone();
            path.push(step);
            todo.push_back((next, path, new_cost));
        }
    }
    let replacement = best?;
    let proof = Proof {
        original: ops.clone(),
        replacement,
        states: 256,
        candidates: tried,
        original_cost: original,
        replacement_cost: best_cost,
        verification: limits.verification,
        objective,
        cpu_cases: if limits.verification == Verification::Cpu {
            1024
        } else {
            0
        },
    };
    (proof.valid(job, limits, clock) && !clock.expired()).then_some(proof)
}

pub(crate) fn synthesize<'a>(
    v: &'a Value,
    limit: usize,
    engine: &mut Engine,
    policy: Policy,
) -> Option<(&'a str, Proof)> {
    let mut ops = vec![];
    let n = flatten(v, &mut ops)?;
    if ops.len() < 2 {
        return None;
    }
    let proof = engine.run(Job::new(limit, policy, ops))?;
    if !(0..=255u8).all(|x| {
        reference(v, i32::from(x))
            == Some(i32::from(
                proof.replacement.iter().fold(x, |a, s| s.apply(a)),
            ))
    }) {
        return None;
    }
    Some((n, proof))
}
#[test]
fn exhaustive_improvement() {
    use Step::*;
    let p = search(&[And(63), And(15), Xor(2), Xor(2)], 256).unwrap();
    assert_eq!(p.replacement, [And(15)]);
    assert!(!verify(&[And(15)], &[And(14)]));
    assert!(search(&[Shr, Shr], 0).is_none())
}

#[test]
fn cached_proof_must_meet_search_grammar_and_time_bound() {
    use Step::*;
    let job = Job::new(256, Policy::Stable, vec![And(15), And(15), And(15)]);
    let dir = std::env::temp_dir().join(format!(
        "forge-unary-cache-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut limits = Limits {
        cache: Some(dir),
        ..Limits::default()
    };
    let (solution, hit) = job.solve(&limits);
    assert!(!hit);
    let mut proof = solution.unwrap();
    assert_eq!(proof.replacement, [And(15)]);
    assert!(job.solve(&limits).1);
    let expired = Deadline(Some(Instant::now()));
    assert!(!proof.valid(&job, &limits, expired));
    assert!(bounded(&job, &limits, expired).is_none());
    let file = job.cache(&limits).unwrap();
    // Still equivalent over all 256 values. The compiler never offered
    // this immediate, so it cannot be a solution for the selected search.
    proof.replacement = vec![Xor(64), And(15)];
    proof.replacement_cost = cost(&proof.replacement);
    assert!(verify(&job.ops, &proof.replacement));
    assert!(!proof.in_alphabet(&job));
    save(&file, &proof);
    let (solution, hit) = job.solve(&limits);
    assert!(!hit);
    assert_eq!(solution.unwrap().replacement, [And(15)]);
    fs::write(&file, [b' '; 16385]).unwrap();
    assert!(cached::<Proof>(&file).is_none());
    limits.exhaustive = true;
    assert_eq!(job.cache(&limits), None);
    let (solution, hit) = job.solve(&limits);
    assert!(!hit);
    assert_eq!(solution.unwrap().replacement, [And(15)]);
    fs::remove_file(&file).unwrap();
    fs::remove_dir(file.parent().unwrap()).unwrap();
}
