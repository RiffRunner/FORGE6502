//! Opt-in explanation of archive reachability and final packed addresses.
//! The linker records the first reference that made a decision. Unused
//! members are listed without attributing invented byte savings to them.
use super::*;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LinkAudit {
    /// Root unit names in input order. Member unit indices continue after them.
    pub roots: Vec<String>,
    pub selected: SelectedMembers,
    pub members: Vec<MemberAudit>,
    /// All packed sections in selected units, including discarded sections.
    pub sections: Vec<SectionAudit>,
    /// Proven cycle contracts in retained code, in actual link order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub budgets: Vec<BudgetAudit>,
    /// Verified fixed routines in callee-first order, one record per entry.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub routines: Vec<RoutineAudit>,
    /// Present only when the caller opted into additional placement probes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placement: Option<PlacementAudit>,
}

/// Static costs of a fully emitted and verified cartridge. Sum of individually
/// established .budget maxima is a placement objective, not a frame WCET.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PlacementCost {
    pub budget_max_sum: u64,
    pub prg_bytes: usize,
    /// Taken relative branches whose target page differs from PC+2.
    pub crossing_branches: usize,
    /// Absolute,X and absolute,Y read sites with a conditional cycle penalty.
    pub indexed_reads: usize,
    /// Number of (site, index) pairs adding a cycle, testing index 0..255.
    pub indexed_crossings: usize,
}

/// Counts apply to the live packed sections after library extraction and
/// pruning. Trial counts exclude the ordinary baseline. Only full verified
/// links can replace it. The explored anchors are a finite subset of starts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PlacementAudit {
    pub limit: usize,
    pub probes: usize,
    /// Ordinary relocation-pass gap checks. The baseline plus all candidate
    /// replays share the linker's existing eight-million-check ceiling.
    pub baseline_gap_checks: usize,
    pub replay_gap_checks: usize,
    pub blocks: usize,
    pub trial_limit: usize,
    pub trials: usize,
    pub verified: usize,
    pub rejected: BTreeMap<String, usize>,
    pub stop: &'static str,
    pub outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_error: Option<String>,
    pub baseline: Option<PlacementCost>,
    pub selected: PlacementCost,
    /// Explicitly movable PRG origin intervals, in link order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub slides: Vec<SlideAudit>,
    /// Common displacement probes for adjacent origins in one PRG window.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub joints: Vec<JointAudit>,
    /// Present only when a caller supplies an additional image constraint.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub constraints: Option<ConstraintAudit>,
    /// Present when a complete nominal image was checked against an
    /// explicitly supplied branch profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<ProfileAudit>,
}

/// A maximal run of touching intervals. Site numbers refer to zero-based
/// entries of PlacementAudit.slides in increasing CPU-address order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct JointAudit {
    pub sites: Vec<usize>,
    /// Smallest permitted displacement ceiling, limited by the free gap
    /// after the last nominal member.
    pub max_delta: usize,
    pub probes: usize,
    /// Best of the probed shifts. May be clipped by the full-link budget.
    pub proposed: Option<u8>,
    pub attempted: bool,
    pub verified: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SlideAudit {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub bank: usize,
    pub first: u16,
    pub last: u16,
    pub selected: u16,
    /// Contiguous nominal prefix before the next cursor or alignment change.
    pub nominal_bytes: usize,
    /// Physical free bytes after that prefix, capped at the bank boundary.
    /// This guides ranking only. Each actual layout must still fit.
    pub free_after: usize,
    pub probes: usize,
}

/// Statistics for the caller's image check only. Both counts include the
/// baseline if it reached the callback. Native failures skip the callback.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ConstraintAudit {
    pub checked: usize,
    pub rejected: BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline_error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BudgetAudit {
    pub unit: usize,
    pub file: String,
    pub line: usize,
    pub column: usize,
    /// Empty contracts have no instruction interval.
    pub bank: Option<usize>,
    pub start: Option<u16>,
    /// Exclusive CPU address, possibly 65536.
    pub end: Option<usize>,
    pub instructions: usize,
    pub limit: usize,
    pub bounds: CycleBounds,
    /// Linked instruction positions visited during the bounded analysis.
    pub positions: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<BudgetCall>,
    /// Linked bank-call sites, in caller address order. Bounds are per call.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub farcalls: Vec<BudgetFarcall>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BudgetCall {
    pub from: u16,
    pub target_bank: usize,
    pub target: u16,
    /// Includes this JSR's return address plus all nested calls.
    pub stack_bytes: u16,
    pub callee: CycleBounds,
    /// Includes both JSR and the callee's RTS.
    pub bounds: CycleBounds,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RoutineAudit {
    pub bank: usize,
    pub start: u16,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub instructions: usize,
    pub positions: usize,
    /// Starts at the first instruction, including all reachable RTS costs.
    pub bounds: CycleBounds,
    /// Additional peak, excluding this routine's incoming return address.
    pub extra_stack_bytes: u16,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<BudgetCall>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub farcalls: Vec<BudgetFarcall>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BudgetFarcall {
    pub from: u16,
    pub target_bank: usize,
    pub target: u16,
    /// Includes both bank writes, shadow save/restore and JSR.
    pub gate_cycles: u32,
    /// Includes RTS and any page crossings inside the leaf.
    pub callee: CycleBounds,
    pub bounds: CycleBounds,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LinkTrigger {
    pub unit: usize,
    pub symbol: String,
    pub kind: &'static str,
    pub file: String,
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MemberAudit {
    pub library: usize,
    pub member: usize,
    pub name: String,
    /// None for dormant members. The same name can occur in several archives.
    pub unit: Option<usize>,
    pub trigger: Option<LinkTrigger>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SectionAudit {
    pub unit: usize,
    pub label: String,
    pub region: PackRegion,
    pub alignment: usize,
    /// User constraint, retained even if the section is unreachable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requested_bank: Option<usize>,
    pub page: bool,
    pub discard: bool,
    pub kept: bool,
    pub reason: &'static str,
    pub trigger: Option<LinkTrigger>,
    /// RAM has no bank. CHR addresses are offsets inside the physical bank.
    pub bank: Option<usize>,
    pub address: Option<u16>,
    pub bytes: Option<usize>,
}

impl From<Request<'_>> for LinkTrigger {
    fn from(r: Request<'_>) -> Self {
        Self {
            unit: r.unit,
            symbol: r.symbol.into(),
            kind: r.kind,
            file: r.at.file.clone(),
            line: r.at.line,
            column: r.at.column,
        }
    }
}

impl LinkAudit {
    pub(super) fn describe(&mut self, selected: &Closure<'_>) {
        let mut optional = selected.sections.iter();
        for (unit, object) in selected.selected.iter().enumerate() {
            for pair in object.nodes.windows(2) {
                let (Kind::Pack(spec), Kind::Label(label)) = (&pair[0].kind, &pair[1].kind) else {
                    continue;
                };
                let trigger = if spec.discard {
                    optional.next().and_then(|s| s.activated_by)
                } else {
                    None
                };
                let reason = match trigger {
                    Some(r) if r.kind == "vector_root" => "vector_root",
                    Some(_) => "reference",
                    None if spec.discard => "unreachable",
                    None => "required",
                };
                self.sections.push(SectionAudit {
                    unit,
                    label: label.clone(),
                    region: spec.region,
                    alignment: spec.alignment,
                    requested_bank: spec.bank,
                    page: spec.page,
                    discard: spec.discard,
                    kept: !spec.discard || trigger.is_some(),
                    reason,
                    trigger: trigger.map(Into::into),
                    bank: None,
                    address: None,
                    bytes: None,
                });
            }
        }
    }
}

/// Link with the same semantics as link_with_selection and report why each
/// member or optional section was needed. Units and indices are zero-based.
pub fn link_with_audit(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
) -> Result<(Image, LinkAudit), Error> {
    let mut audit = LinkAudit::default();
    let (image, selected) = resolve_inner(objects, libraries, cfg, true, Some(&mut audit), None)?;
    audit.selected = selected;
    Ok((image, audit))
}

/// Same archive semantics as link_with_audit, plus optional relocations
/// tested against a deterministic gap-probe and full-link budget.
pub fn link_with_search(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
    max_checks: usize,
) -> Result<(Image, LinkAudit), Error> {
    search(objects, libraries, cfg, max_checks, true, None)
}

/// Same trailing-fallthrough rules as link_executable, even for a single
/// object. Suitable for source builds which produce a runnable cartridge.
pub fn link_executable_with_search(
    objects: &[Object],
    cfg: &Config,
    max_checks: usize,
) -> Result<(Image, LinkAudit), Error> {
    search(objects, &[], cfg, max_checks, false, None)
}

/// Like link_with_search, with one additional acceptance check on each
/// native-verified image, including the baseline. The second argument lists
/// selected archive members in extraction order. The callback must be pure,
/// bounded and deterministic. Its errors exclude a layout from consideration.
pub fn link_with_search_checked(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
    max_checks: usize,
    check: impl Fn(&Image, &[(usize, usize)]) -> Result<(), Error>,
) -> Result<(Image, LinkAudit), Error> {
    search(
        objects,
        libraries,
        cfg,
        max_checks,
        true,
        Some(Validation {
            check: &check,
            profile: None,
        }),
    )
}

/// Check each verified standalone cartridge as in link_with_search_checked,
/// keeping the strict executable entry and fallthrough rules. No library
/// members are selected. The check also runs when nothing can move.
pub fn link_executable_with_search_checked(
    objects: &[Object],
    cfg: &Config,
    max_checks: usize,
    check: impl Fn(&Image, &[(usize, usize)]) -> Result<(), Error>,
) -> Result<(Image, LinkAudit), Error> {
    search(
        objects,
        &[],
        cfg,
        max_checks,
        false,
        Some(Validation {
            check: &check,
            profile: None,
        }),
    )
}

/// Apply measured branch weights to slide search on the selected objects.
/// The callback has the same contract as link_with_search_checked. Counts
/// affect costs only and cannot waive a constraint, budget or relocation.
pub fn link_with_search_profiled(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
    max_checks: usize,
    profile: &PlacementProfile,
    check: impl Fn(&Image, &[(usize, usize)]) -> Result<(), Error>,
) -> Result<(Image, LinkAudit), Error> {
    search(
        objects,
        libraries,
        cfg,
        max_checks,
        true,
        Some(Validation {
            check: &check,
            profile: Some(profile),
        }),
    )
}

/// Like link_with_search_profiled with strict executable checks and
/// no libraries. A profile must describe the same nominal cartridge.
pub fn link_executable_with_search_profiled(
    objects: &[Object],
    cfg: &Config,
    max_checks: usize,
    profile: &PlacementProfile,
    check: impl Fn(&Image, &[(usize, usize)]) -> Result<(), Error>,
) -> Result<(Image, LinkAudit), Error> {
    search(
        objects,
        &[],
        cfg,
        max_checks,
        false,
        Some(Validation {
            check: &check,
            profile: Some(profile),
        }),
    )
}

fn search(
    objects: &[Object],
    libraries: &[Library],
    cfg: &Config,
    limit: usize,
    fragments: bool,
    check: Option<Validation<'_>>,
) -> Result<(Image, LinkAudit), Error> {
    if !(1..=1_000_000).contains(&limit) {
        return Err(Error {
            code: "E3113".into(),
            file: "<link>".into(),
            line: 1,
            column: 1,
            message: "placement search requires 1..1000000 additional gap probes".into(),
        });
    }
    let mut log = LinkAudit {
        placement: Some(PlacementAudit {
            limit,
            ..Default::default()
        }),
        ..Default::default()
    };
    let (image, selected) =
        resolve_inner(objects, libraries, cfg, fragments, Some(&mut log), check)?;
    log.selected = selected;
    Ok((image, log))
}
