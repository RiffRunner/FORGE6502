//! Bounded counterexample-guided enumeration. A signature accelerates
//! rejection. If a sampled solution fails the full oracle, add its first
//! bad pair and rebuild the frontier. Each restart spends the same budget.
use super::*;
const SEEDS: [[u8; 2]; 10] = [
    [0, 0],
    [0, 255],
    [255, 0],
    [255, 255],
    [1, 0],
    [0, 1],
    [1, 1],
    [170, 85],
    [85, 170],
    [128, 127],
];
pub(super) const REFINEMENTS: usize = 14;
type Signature = [u8; SEEDS.len() + REFINEMENTS];

struct Search<'a> {
    problem: &'a Problem,
    limits: &'a Limits,
    clock: Deadline,
    spent: usize,
    extra: Vec<[u8; 2]>,
    best: Option<Vec<Op>>,
    bound: Cost,
}
fn grammar(problem: &Problem) -> (BTreeSet<u8>, Vec<Op>) {
    let mut vals = BTreeSet::from([
        0,
        1,
        255,
        problem.spec.eval(0, 0),
        problem.spec.eval(255, 0),
        problem.spec.eval(0, 255),
    ]);
    let mut right_shift = false;
    for token in &problem.spec.code {
        match token {
            Token::Read(Source::Imm(n)) => {
                vals.insert(*n);
                vals.insert(!n);
            }
            Token::Shr(_) => right_shift = true,
            _ => {}
        }
    }
    // Alphabet order is stable across hosts and optimization workers.
    let mut alphabet = vec![Op::Shl, Op::Shr];
    for source in [Source::Left, Source::Right]
        .into_iter()
        .chain(vals.iter().copied().map(Source::Imm))
    {
        alphabet.extend([
            Op::And(source),
            Op::Or(source),
            Op::Xor(source),
            Op::Add(source),
            Op::Sub(source),
        ]);
        if right_shift
            && problem.alr
            && let Source::Imm(n) = source
        {
            alphabet.push(Op::Alr(n));
        }
    }
    (vals, alphabet)
}
pub(super) fn in_alphabet(problem: &Problem, code: &[Op]) -> bool {
    let Some((Op::Lda(source), steps)) = code.split_first() else {
        return false;
    };
    let (vals, alphabet) = grammar(problem);
    if matches!(source,Source::Imm(n) if !vals.contains(n)) {
        return false;
    }
    steps.iter().all(|step| alphabet.contains(step))
}
pub(super) fn find(problem: &Problem, limits: &Limits, clock: Deadline) -> Option<Certificate> {
    let mut s = Search {
        problem,
        limits,
        clock,
        spent: 0,
        extra: vec![],
        best: None,
        bound: problem.cost,
    };
    let (vals, alphabet) = grammar(problem);
    loop {
        match s.enumerate(&vals, &alphabet) {
            ResultKind::Done => break,
            ResultKind::Budget if !limits.exhaustive => break,
            ResultKind::Refine(pair) if s.extra.len() < REFINEMENTS => s.extra.push(pair),
            _ => return None,
        }
    }
    let proof = Certificate {
        inputs: problem.spec.inputs,
        original: problem.spec.code.clone(),
        replacement: s.best?,
        original_cost: problem.cost,
        replacement_cost: s.bound,
        states: DOMAIN,
        candidates: s.spent,
        refinements: s.extra,
        verification: limits.verification,
        cpu_cases: if limits.verification == Verification::Cpu {
            DOMAIN * 4
        } else {
            0
        },
        objective: limits.objective,
    };
    proof.valid(problem, limits, clock).then_some(proof)
}

enum ResultKind {
    Done,
    Budget,
    Refine([u8; 2]),
    Failure,
}
impl Search<'_> {
    fn viable(&self, cost: Cost) -> bool {
        let obj = self.limits.objective;
        obj.beats(cost, self.problem.cost) && obj.rank(cost) < obj.rank(self.bound)
    }
    fn spend(&mut self) -> Option<ResultKind> {
        if self.spent >= self.problem.work {
            return Some(ResultKind::Budget);
        }
        if self.spent.is_multiple_of(128) && self.clock.expired() {
            return Some(ResultKind::Failure);
        }
        self.spent += 1;
        None
    }
    fn verify(&mut self, steps: Vec<Op>, cost: Cost) -> Option<ResultKind> {
        match verify::counterexample(&self.problem.spec, &steps, self.clock) {
            Err(()) => return Some(ResultKind::Failure),
            Ok(Some(pair)) => return Some(ResultKind::Refine(pair)),
            Ok(None) => {}
        }
        self.best = Some(steps);
        self.bound = cost;
        None
    }
    fn enumerate(&mut self, vals: &BTreeSet<u8>, alphabet: &[Op]) -> ResultKind {
        let p = self.problem;
        let mut points = [[0u8; 2]; SEEDS.len() + REFINEMENTS];
        points[..SEEDS.len()].copy_from_slice(&SEEDS);
        points[SEEDS.len()..SEEDS.len() + self.extra.len()].copy_from_slice(&self.extra);
        let goal = points.map(|[x, y]| p.spec.eval(x, y));
        let length = self.limits.length.min(8);
        let mut queue = VecDeque::new();
        // First try short merge expressions. This ordering is a speed
        // heuristic. It has no bearing on verification or eligibility.
        if length >= 4 {
            for &k in vals {
                for (a, b) in [(Source::Left, Source::Right), (Source::Right, Source::Left)] {
                    let path = [Op::Lda(a), Op::Xor(b), Op::And(Source::Imm(k)), Op::Xor(b)];
                    if let Some(why) = self.spend() {
                        return why;
                    }
                    let c = p.price(&path);
                    if self.viable(c)
                        && points.map(|[x, y]| path.iter().fold(0, |a, s| s.eval(a, x, y))) == goal
                        && let Some(why) = self.verify(path.to_vec(), c)
                    {
                        return why;
                    }
                }
            }
        }
        // Extract a field before combining it with the other input. These
        // paths are particularly useful without the immediate ALR encoding.
        if length >= 4 {
            for &token in &p.spec.code {
                let shift = match token {
                    Token::Shr(1) => Op::Shr,
                    Token::Shl(1) => Op::Shl,
                    _ => continue,
                };
                for &k in vals {
                    for (a, b) in [(Source::Left, Source::Right), (Source::Right, Source::Left)] {
                        for combine in [Op::And(b), Op::Or(b), Op::Xor(b), Op::Add(b)] {
                            let path = [Op::Lda(a), Op::And(Source::Imm(k)), shift, combine];
                            if let Some(why) = self.spend() {
                                return why;
                            }
                            let c = p.price(&path);
                            if self.viable(c)
                                && points.map(|[x, y]| path.iter().fold(0, |a, s| s.eval(a, x, y)))
                                    == goal
                                && let Some(why) = self.verify(path.to_vec(), c)
                            {
                                return why;
                            }
                        }
                    }
                }
            }
        }
        for source in [Source::Left, Source::Right]
            .into_iter()
            .chain(vals.iter().copied().map(Source::Imm))
        {
            if let Some(why) = self.spend() {
                return why;
            }
            let step = Op::Lda(source);
            let c = step.cost(p.spec.inputs);
            if !self.viable(c) {
                continue;
            }
            let sig = points.map(|[x, y]| source.read(x, y));
            if sig == goal {
                if let Some(why) = self.verify(vec![step], c) {
                    return why;
                }
            } else if length > 1 && self.viable((c.0 + 2, c.1 + 1)) {
                if queue.len() + 1 > self.limits.max_states {
                    return ResultKind::Failure;
                }
                queue.push_back((sig, vec![step], c));
            }
        }
        let mut seen = HashMap::<Signature, Vec<Score>>::new();
        let mut stored = 0usize;
        while let Some((sig, path, c)) = queue.pop_front() {
            if !self.viable((c.0 + 2, c.1 + 1)) {
                continue;
            }
            for &step in alphabet {
                if let Some(why) = self.spend() {
                    return why;
                }
                let extra = step.cost(p.spec.inputs);
                let cost = (c.0 + extra.0, c.1 + extra.1);
                if !self.viable(cost) {
                    continue;
                }
                let next: Signature =
                    std::array::from_fn(|i| step.eval(sig[i], points[i][0], points[i][1]));
                if next == goal {
                    let mut code = path.clone();
                    code.push(step);
                    if let Some(why) = self.verify(code, cost) {
                        return why;
                    }
                    continue;
                }
                if path.len() + 1 >= length || !self.viable((cost.0 + 2, cost.1 + 1)) {
                    continue;
                }
                let score = Score {
                    count: path.len() + 1,
                    cycles: cost.0,
                    bytes: cost.1,
                };
                if seen
                    .get(&next)
                    .is_some_and(|scores| scores.iter().any(|v| v.dominates(score)))
                {
                    continue;
                }
                if stored + queue.len() + 2 > self.limits.max_states {
                    return ResultKind::Failure;
                }
                let scores = seen.entry(next).or_default();
                let old = scores.len();
                scores.retain(|v| !score.dominates(*v));
                stored = stored + 1 - (old - scores.len());
                scores.push(score);
                let mut code = path.clone();
                code.push(step);
                queue.push_back((next, code, cost));
            }
        }
        ResultKind::Done
    }
}
