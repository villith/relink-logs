//! Sigil Synthesis prediction engine.
//!
//! Pure port of the game's synthesis commit (RVA 0x1d10b40 in v2.1.1,
//! reverse-engineered). The hook takes the input snapshot in-process
//! (game-reader crate, served over the toolbox RPC channel); everything here
//! is deterministic and unit-testable.

use serde::{Deserialize, Serialize};

pub use game_reader::xorshift32;
/// The game's "no trait in this slot" sentinel.
pub use game_reader::EMPTY_KEY as EMPTY_TRAIT;
pub use protocol::toolbox::{SynthesisSeed, SynthesisSigil, SynthesisSnapshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prediction {
    pub trait1: u32,
    pub trait2: Option<u32>,
    /// true = the weighted roll hit the upgraded (level-15) outcome.
    pub lucky: bool,
}

fn trait_sum(s: &SynthesisSigil) -> u64 {
    let t1 = if s.trait1 == EMPTY_TRAIT {
        0
    } else {
        s.trait1 as u64
    };
    let t2 = if s.trait2 == EMPTY_TRAIT {
        0
    } else {
        s.trait2 as u64
    };
    t1 + t2
}

fn rank(s: &SynthesisSigil) -> u32 {
    let l1 = if s.trait1 == EMPTY_TRAIT {
        0
    } else {
        s.trait1_level
    };
    let l2 = if s.trait2 == EMPTY_TRAIT {
        0
    } else {
        s.trait2_level
    };
    l1.wrapping_add(l2)
}

/// Predict the result of synthesizing `a` + `b` under `snap`'s RNG state.
///
/// Since v2.1.1 the result takes one trait from each sigil, so it never
/// repeats either sigil's own pair. Exact for the two-trait sigils the game
/// accepts as material ([`is_eligible`]).
pub fn predict(snap: &SynthesisSnapshot, a: &SynthesisSigil, b: &SynthesisSigil) -> Prediction {
    let pair_key =
        trait_sum(a) + trait_sum(b) + (a.record_level.wrapping_add(b.record_level) as u32) as u64;
    let n = snap
        .pair_counters
        .get(&pair_key)
        .copied()
        .unwrap_or(0)
        .wrapping_add(1);
    let warm = (n.wrapping_mul(9) as u64)
        .wrapping_add(pair_key)
        .wrapping_add(snap.saved_seed as u64)
        % 1000;

    let mut s = snap.rng_state;
    for _ in 0..warm {
        s = xorshift32(s);
    }

    let (lo, hi) = snap
        .level_weights
        .get(&rank(a).wrapping_add(rank(b)))
        .copied()
        .unwrap_or((0, 0));
    s = xorshift32(s); // the level roll always draws, even with no weights
    let weight_total = lo.wrapping_add(hi);
    let lucky = weight_total > 0 && (s % weight_total) >= lo;

    // The game works on a zero-filled four-slot list and treats slots 0-1 and
    // 2-3 as the two sigils' pairs, whatever the count.
    let mut slots = [0u32; 4];
    let mut count = 0;
    for t in [a.trait1, a.trait2, b.trait1, b.trait2] {
        if t != EMPTY_TRAIT {
            slots[count] = t;
            count += 1;
        }
    }
    debug_assert!(count > 0, "predict() called with two traitless sigils");

    slots[..2].sort_unstable();
    if count > 2 {
        slots[2..count].sort_unstable();
        if slots[2..count] < slots[..2] {
            slots[..count].rotate_left(2);
        }
    }

    let mut picked: Vec<u32> = Vec::with_capacity(2);
    for pair in (0..count).step_by(2) {
        s = xorshift32(s);
        picked.push(slots[pair + (s & 1) as usize]);
    }
    picked.sort_unstable();
    let len = picked.len();
    for i in 0..len {
        s = xorshift32(s);
        let rem = (len - i) as u32;
        let mut r = s;
        if r >= rem {
            r %= rem;
        }
        picked.swap(i, i + r as usize);
    }

    Prediction {
        trait1: picked[0],
        trait2: picked.get(1).copied(),
        lucky,
    }
}

/// True when the game has latched its synthesis seed.
///
/// Entering the synthesis screen copies the live RNG slot into the manager's
/// saved seed (`FUN_141ce1240`), and every commit restores the slot from that
/// seed as it returns — both leave the two words equal, so at rest they agree.
/// While they disagree the player has not opened the screen since the stream
/// last moved (completing a quest reseeds it), and opening it WILL relatch:
/// any prediction made now is computed from a seed the game is about to
/// replace, which is why the first synthesis after a quest reads wrong.
pub fn seed_latched(snap: &SynthesisSnapshot) -> bool {
    snap.rng_state == snap.saved_seed
}

/// How many syntheses this save has performed, as the sum of every pair
/// counter. Both seed words survive a synthesis untouched (the commit puts the
/// RNG slot back), so this is the only thing a staleness poll can compare to
/// notice one — and a synthesis does change its own pair's warm-up.
pub fn synth_count(snap: &SynthesisSnapshot) -> u32 {
    snap.pair_counters
        .values()
        .copied()
        .fold(0, u32::wrapping_add)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SynthesisQuery {
    pub trait1: u32,
    pub trait2: Option<u32>,
    pub any_order: bool,
    pub require_lucky: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SynthesisMatch {
    pub sigil_a: SynthesisSigil,
    pub sigil_b: SynthesisSigil,
    pub prediction: Prediction,
    /// Item id of the result sigil (for display), when known.
    pub result_sigil_id: Option<u32>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SynthesisStatus {
    pub game_running: bool,
    pub sigil_count: u32,
    /// True when RNG state is 0 (the game will reseed from entropy — unpredictable).
    pub rng_unpredictable: bool,
    /// False while the game has not latched its synthesis seed — see
    /// [`seed_latched`]. Predictions made now are computed from a seed the
    /// game replaces the moment the player opens the synthesis screen.
    pub seed_latched: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SynthesisSearchResponse {
    pub matches: Vec<SynthesisMatch>,
    pub pairs_tested: u64,
    pub sigil_count: u32,
    pub rng_unpredictable: bool,
    /// Seed identity the search was computed from; when the live values move
    /// off these, the result list is stale. All three must be compared: a
    /// synthesis moves only `synth_count`, and relatching moves only the two
    /// seed words.
    pub rng_state: u32,
    pub saved_seed: u32,
    pub synth_count: u32,
    /// False when the game had not latched its seed at search time — see
    /// [`seed_latched`].
    pub seed_latched: bool,
}

/// Item ids of "special" sigils the game refuses as synthesis material
/// (character sigils, single-trait uniques). Baked from gem.tbl's special
/// flag by scripts/gen-synthesis-excluded-sigils.py.
fn excluded_sigils() -> &'static std::collections::HashSet<u32> {
    static SET: std::sync::OnceLock<std::collections::HashSet<u32>> = std::sync::OnceLock::new();
    SET.get_or_init(|| {
        serde_json::from_str::<Vec<String>>(include_str!(
            "../../assets/synthesis-excluded-sigils.json"
        ))
        .expect("synthesis-excluded-sigils.json is a JSON string array")
        .into_iter()
        .map(|s| {
            u32::from_str_radix(&s, 16).expect("synthesis-excluded-sigils.json entries are hex ids")
        })
        .collect()
    })
}

const LEVEL_BASE: u32 = 11;
const LEVEL_UPGRADED: u32 = 15;

/// A sigil can be used in synthesis if it has two real traits, both at the
/// base level or higher, and it is not a "special" sigil (gem.tbl flag; see
/// `excluded_sigils`). Level rule confirmed live (2026-07-18).
pub fn is_eligible(s: &SynthesisSigil) -> bool {
    s.trait1 != EMPTY_TRAIT
        && s.trait2 != EMPTY_TRAIT
        && s.trait1_level >= LEVEL_BASE
        && s.trait2_level >= LEVEL_BASE
        && !excluded_sigils().contains(&s.sigil_id)
}

/// True when material sigil `s` already matches-or-beats the result the
/// synthesis would produce — the same trait pair (order-independent: a sigil is
/// the same item whichever slot each trait sits in) at the same level or
/// higher. Feeding such a sigil in gains nothing (same level) or is a strict
/// downgrade (higher level), so `search` drops the pair.
///
/// The level comparison is `>=`, not `==`, so a *lower*-level copy of the
/// result pair is still kept: pairing it can hit the lucky (level-15) upgrade,
/// a real gain. That is the `require_lucky` case — the result is level 15, so a
/// level-11 A+B in the box is worth recommending as material.
fn is_redundant_material(result: &Prediction, s: &SynthesisSigil) -> bool {
    let same_pair = (s.trait1 == result.trait1 && result.trait2 == Some(s.trait2))
        || (result.trait2 == Some(s.trait1) && s.trait2 == result.trait1);
    let result_level = if result.lucky {
        LEVEL_UPGRADED
    } else {
        LEVEL_BASE
    };
    same_pair && sigil_level(s) >= result_level
}

/// The prediction-relevant identity of a sigil. Two sigils with the same key
/// always synthesize identically (the instance uid does not affect the result,
/// confirmed live), so search() collapses them to one representative.
fn dedup_key(s: &SynthesisSigil) -> (u32, u32, u32, u32, i32) {
    (
        s.trait1,
        s.trait1_level,
        s.trait2,
        s.trait2_level,
        s.record_level,
    )
}

/// A sigil's display level: eligible sigils have two real traits, whose
/// levels are equal in practice; take the max so a mixed pair still sorts
/// sensibly. Feeds the cheapest-materials-first result order.
fn sigil_level(s: &SynthesisSigil) -> u32 {
    s.trait1_level.max(s.trait2_level)
}

/// Test every unordered pair of ELIGIBLE, distinct-identity sigils whose
/// combined traits could contain the queried ones; return (all matches,
/// sorted by lowest input sigil levels first, and the pair count actually
/// predicted).
pub fn search(snap: &SynthesisSnapshot, q: &SynthesisQuery) -> (Vec<SynthesisMatch>, u64) {
    let has = |s: &SynthesisSigil, t: u32| s.trait1 == t || s.trait2 == t;
    let wanted = |p: &Prediction| -> bool {
        if q.require_lucky && !p.lucky {
            return false;
        }
        match q.trait2 {
            None => p.trait1 == q.trait1 || (q.any_order && p.trait2 == Some(q.trait1)),
            Some(t2) => {
                let exact = p.trait1 == q.trait1 && p.trait2 == Some(t2);
                let swapped = p.trait1 == t2 && p.trait2 == Some(q.trait1);
                exact || (q.any_order && swapped)
            }
        }
    };

    // Only eligible sigils can be synthesized, and identical-identity copies
    // predict the same result, so collapse them to one representative each.
    let mut seen = std::collections::HashSet::new();
    let pool: Vec<&SynthesisSigil> = snap
        .sigils
        .iter()
        .filter(|s| is_eligible(s))
        .filter(|s| seen.insert(dedup_key(s)))
        .collect();

    let mut matches = Vec::new();
    let mut tested = 0u64;
    for i in 0..pool.len() {
        for j in (i + 1)..pool.len() {
            let (a, b) = (pool[i], pool[j]);
            if !has(a, q.trait1) && !has(b, q.trait1) {
                continue;
            }
            if let Some(t2) = q.trait2 {
                if !has(a, t2) && !has(b, t2) {
                    continue;
                }
            }
            tested += 1;
            let p = predict(snap, a, b);
            if wanted(&p) && !is_redundant_material(&p, a) && !is_redundant_material(&p, b) {
                matches.push(SynthesisMatch {
                    sigil_a: a.clone(),
                    sigil_b: b.clone(),
                    prediction: p,
                    result_sigil_id: snap.trait_to_item.get(&p.trait1).copied(),
                });
            }
        }
    }
    // Cheapest materials first: (11,11) pairs, then (11,15), then (15,15).
    // Stable, so equal-level pairs keep discovery order.
    matches.sort_by_key(|m| {
        let (la, lb) = (sigil_level(&m.sigil_a), sigil_level(&m.sigil_b));
        (la.min(lb), la.max(lb))
    });
    (matches, tested)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sigil(uid: u32, t1: u32, l1: u32, t2: u32, l2: u32, rec: i32) -> SynthesisSigil {
        SynthesisSigil {
            uid,
            sigil_id: 0,
            trait1: t1,
            trait1_level: l1,
            trait2: t2,
            trait2_level: l2,
            record_level: rec,
        }
    }

    /// Reference sequence computed independently from the decompiled
    /// algorithm: s=1 -> 0x1000a001, 0x45000201, 0x451080a1, 0x10150a23, ...
    #[test]
    fn xorshift32_reference_sequence() {
        let mut s = 1u32;
        let expect = [
            0x1000a001u32,
            0x45000201,
            0x451080a1,
            0x10150a23,
            0x2814b28b,
        ];
        for e in expect {
            s = xorshift32(s);
            assert_eq!(s, e);
        }
    }

    /// Full predict() against an independently computed fixture (a Python
    /// model of the v2.1.1 commit's disassembly):
    /// A = {t 0x100 l11, t 0x200 l15, rec 5}, B = {t 0x300 l12, t 0x400 l3, rec 7}
    /// pair_key = 0x100+0x200+0x300+0x400+(5+7) = 2572; counters empty -> n=1;
    /// saved_seed = 42 -> warm = (9+2572+42) % 1000 = 623.
    /// rng_state = 123456789; weights {41: (3,7)}.
    #[test]
    fn predict_reference_fixture() {
        let a = sigil(0xA, 0x100, 11, 0x200, 15, 5);
        let b = sigil(0xB, 0x300, 12, 0x400, 3, 7);
        let mut snap = SynthesisSnapshot {
            rng_state: 123_456_789,
            saved_seed: 42,
            ..Default::default()
        };
        snap.level_weights.insert(41, (3, 7));
        let p = predict(&snap, &a, &b);
        assert_eq!(p.trait1, 0x200);
        assert_eq!(p.trait2, Some(0x400));
        assert!(p.lucky);
    }

    /// v2.1.1: the result takes exactly one trait from each base sigil, so it
    /// can never repeat either base's own pair.
    #[test]
    fn predict_takes_one_trait_from_each_sigil() {
        let a = sigil(0xA, 0x100, 11, 0x200, 11, 5);
        let b = sigil(0xB, 0x300, 11, 0x400, 11, 7);
        let from = |s: &SynthesisSigil, p: &Prediction| {
            [Some(p.trait1), p.trait2]
                .into_iter()
                .filter(|t| *t == Some(s.trait1) || *t == Some(s.trait2))
                .count()
        };
        for rng_state in 1..=500u32 {
            let snap = SynthesisSnapshot {
                rng_state,
                saved_seed: 42,
                ..Default::default()
            };
            let p = predict(&snap, &a, &b);
            assert_eq!(
                (from(&a, &p), from(&b, &p)),
                (1, 1),
                "rng {rng_state}: {p:?}"
            );
        }
    }

    /// Which sigil sits in which slot must not matter: the game orders the two
    /// trait pairs itself before drawing.
    #[test]
    fn predict_is_symmetric() {
        let a = sigil(0xA, 0x900, 11, 0x200, 15, 5);
        let b = sigil(0xB, 0x300, 12, 0x400, 3, 7);
        for rng_state in 1..=200u32 {
            let mut snap = SynthesisSnapshot {
                rng_state,
                saved_seed: 7,
                ..Default::default()
            };
            snap.level_weights.insert(41, (10, 1));
            assert_eq!(predict(&snap, &a, &b), predict(&snap, &b, &a));
        }
    }

    /// Missing weight entry (or lo+hi == 0) can never be lucky, but the level
    /// draw still advances the stream before the picks.
    #[test]
    fn predict_no_weights_is_never_lucky() {
        let a = sigil(0xA, 0x100, 11, 0x200, 15, 5);
        let b = sigil(0xB, 0x300, 12, 0x400, 3, 7);
        let snap = SynthesisSnapshot {
            rng_state: 123_456_789,
            saved_seed: 42,
            ..Default::default()
        };
        let p = predict(&snap, &a, &b);
        assert!(!p.lucky);
        // Same draws as the reference fixture -> same outcome.
        assert_eq!(p.trait1, 0x200);
        assert_eq!(p.trait2, Some(0x400));
    }

    /// A pair counter shifts the warm-up by 9 per prior synthesis.
    #[test]
    fn predict_pair_counter_changes_warmup() {
        let a = sigil(0xA, 0x100, 11, 0x200, 15, 5);
        let b = sigil(0xB, 0x300, 12, 0x400, 3, 7);
        let mut snap = SynthesisSnapshot {
            rng_state: 123_456_789,
            saved_seed: 42,
            ..Default::default()
        };
        let base = predict(&snap, &a, &b);
        snap.pair_counters.insert(2572, 3); // n becomes 4 -> warm = 650 instead of 623
        let shifted = predict(&snap, &a, &b);
        assert_ne!(base, shifted);
        // Python reference for warm=650.
        assert_eq!(shifted.trait1, 0x400);
        assert_eq!(shifted.trait2, Some(0x100));
    }

    /// Two eligible sigils A(0x100,0x300) + B(0x200,0x400), all traits lvl 11,
    /// at rng 987654321 seed 42 -> predict() = (0x400, 0x300) not lucky
    /// (independent Python reference). trait_to_item maps the slot-1 trait.
    fn search_snap() -> SynthesisSnapshot {
        let mut snap = SynthesisSnapshot {
            rng_state: 987_654_321,
            saved_seed: 42,
            ..Default::default()
        };
        snap.trait_to_item.insert(0x400, 0x9999);
        snap.sigils = vec![
            sigil(1, 0x100, 11, 0x300, 11, 5),
            sigil(2, 0x200, 11, 0x400, 11, 7),
        ];
        snap
    }

    /// The one eligible pair (1,2) predicts (0x400, 0x300).
    #[test]
    fn search_finds_matching_pair() {
        let snap = search_snap();
        let q = SynthesisQuery {
            trait1: 0x400,
            trait2: Some(0x300),
            any_order: false,
            require_lucky: false,
        };
        let (matches, tested) = search(&snap, &q);
        assert_eq!(tested, 1);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].sigil_a.uid, 1);
        assert_eq!(matches[0].sigil_b.uid, 2);
        assert_eq!(matches[0].result_sigil_id, Some(0x9999));
    }

    /// "Special" sigils (character sigils, single-trait uniques — flagged in
    /// gem.tbl, baked into synthesis-excluded-sigils.json) can never be
    /// synthesis material, even with two level-11+ traits. 0xDA9136A1 is
    /// War Elemental; 0x936DFE00 is Fearless Spirit.
    #[test]
    fn special_sigils_are_not_eligible() {
        let mut s = sigil(1, 0x100, 11, 0x300, 11, 5);
        assert!(is_eligible(&s));
        s.sigil_id = 0xDA9136A1;
        assert!(!is_eligible(&s));
        s.sigil_id = 0x936DFE00;
        assert!(!is_eligible(&s));
    }

    /// A special sigil in the box is never paired by search().
    #[test]
    fn search_skips_special_sigils() {
        let mut snap = search_snap();
        // Same traits as eligible sigil 1, but carrying War Elemental's item id.
        let mut special = sigil(3, 0x100, 11, 0x300, 11, 5);
        special.sigil_id = 0xDA9136A1;
        // Distinct record_level so dedup can't be what hides it.
        special.record_level = 6;
        snap.sigils.push(special);
        let q = SynthesisQuery {
            trait1: 0x200,
            trait2: None,
            any_order: true,
            require_lucky: false,
        };
        let (_m, tested) = search(&snap, &q);
        // Only the (1,2) pair — the special sigil joins no pair.
        assert_eq!(tested, 1);
    }

    /// Ineligible sigils (1-trait or below level 11) are never paired.
    #[test]
    fn search_skips_ineligible_sigils() {
        let mut snap = search_snap();
        // A 1-trait sigil and a below-level-11 2-trait sigil; neither is usable.
        snap.sigils.push(sigil(3, 0x200, 15, EMPTY_TRAIT, 0, 9));
        snap.sigils.push(sigil(4, 0x100, 10, 0x400, 11, 9)); // trait1 below 11
        let q = SynthesisQuery {
            trait1: 0x200,
            trait2: None,
            any_order: true,
            require_lucky: false,
        };
        let (_m, tested) = search(&snap, &q);
        // Only the single eligible pair (1,2) is ever predicted.
        assert_eq!(tested, 1);
    }

    /// Identical-identity copies collapse to one representative (uid ignored).
    #[test]
    fn search_dedups_identical_sigils() {
        let mut snap = search_snap();
        // Three extra copies of sigil 1 (same traits/levels/rec, different uid).
        snap.sigils.push(sigil(10, 0x100, 11, 0x300, 11, 5));
        snap.sigils.push(sigil(11, 0x100, 11, 0x300, 11, 5));
        snap.sigils.push(sigil(12, 0x100, 11, 0x300, 11, 5));
        let q = SynthesisQuery {
            trait1: 0x400,
            trait2: Some(0x300),
            any_order: false,
            require_lucky: false,
        };
        let (matches, tested) = search(&snap, &q);
        // Still just one distinct pair, one match — not four.
        assert_eq!(tested, 1);
        assert_eq!(matches.len(), 1);
    }

    /// Exact order excludes the swapped outcome; any_order accepts it.
    #[test]
    fn search_order_toggle() {
        let snap = search_snap();
        let exact = SynthesisQuery {
            trait1: 0x300,
            trait2: Some(0x400),
            any_order: false,
            require_lucky: false,
        };
        let (m, _) = search(&snap, &exact);
        assert!(m.is_empty());
        let any = SynthesisQuery {
            trait1: 0x300,
            trait2: Some(0x400),
            any_order: true,
            require_lucky: false,
        };
        let (m, _) = search(&snap, &any);
        assert_eq!(m.len(), 1);
    }

    /// require_lucky filters out normal rolls (fixture has no weights -> never lucky).
    #[test]
    fn search_require_lucky() {
        let snap = search_snap();
        let q = SynthesisQuery {
            trait1: 0x400,
            trait2: Some(0x300),
            any_order: false,
            require_lucky: true,
        };
        let (m, _) = search(&snap, &q);
        assert!(m.is_empty());
    }

    /// A trait both sigils carry can be drawn from each, giving a result that
    /// holds it twice: A = {0x100 l5, 0x300 l10, rec 2},
    /// B = {0x300 l12, 0x400 l1, rec 3}; pair_key = 2821, seed 100 -> warm 930;
    /// rng 987654321; ranksum 28, weights {28: (2,5)}. Python reference.
    #[test]
    fn predict_can_draw_a_shared_trait_from_both_sigils() {
        let a = sigil(0xA, 0x100, 5, 0x300, 10, 2);
        let b = sigil(0xB, 0x300, 12, 0x400, 1, 3);
        let mut snap = SynthesisSnapshot {
            rng_state: 987_654_321,
            saved_seed: 100,
            ..Default::default()
        };
        snap.level_weights.insert(28, (2, 5));
        let p = predict(&snap, &a, &b);
        assert_eq!(p.trait1, 0x300);
        assert_eq!(p.trait2, Some(0x300));
        assert!(p.lucky);
    }

    /// Matches are sorted cheapest-materials-first: by the pair's input sigil
    /// levels, (11,11) before (11,15) before (15,15), ties keeping discovery
    /// order. Four sigils — two 0x200 sources and two 0x300 sources at mixed
    /// levels — each pair into the non-owned (0x200,0x300) result, so every
    /// viable pair is a genuine (non-redundant) match differing only in level
    /// key. The rng is chosen so all four pairs predict the target.
    #[test]
    fn search_sorts_matches_by_input_levels() {
        let snap = SynthesisSnapshot {
            rng_state: 2,
            saved_seed: 1,
            sigils: vec![
                sigil(1, 0x200, 15, 0xA3, 15, 1),
                sigil(2, 0x300, 15, 0xA4, 15, 2),
                sigil(3, 0x200, 11, 0xA1, 11, 3),
                sigil(4, 0x300, 11, 0xA2, 11, 4),
            ],
            ..Default::default()
        };
        let q = SynthesisQuery {
            trait1: 0x200,
            trait2: Some(0x300),
            any_order: true,
            require_lucky: false,
        };
        let (matches, _) = search(&snap, &q);
        // Discovery order (1,2),(1,4),(2,3),(3,4) has level keys
        // (15,15),(11,15),(11,15),(11,11). Sorted cheapest-first, ties keeping
        // discovery order: (3,4), (1,4), (2,3), (1,2).
        let uids: Vec<(u32, u32)> = matches
            .iter()
            .map(|m| (m.sigil_a.uid, m.sigil_b.uid))
            .collect();
        assert_eq!(uids, vec![(3, 4), (1, 4), (2, 3), (1, 2)]);
    }

    /// Entering the synthesis screen latches the live RNG slot into the
    /// manager's saved seed (`FUN_141ce1240`), and the commit restores the
    /// slot from that seed on its way out — both leave the two words equal.
    /// A MISMATCH therefore means the game has not latched since the stream
    /// last moved, so the seed every prediction used is about to change the
    /// moment the player opens the screen.
    #[test]
    fn seed_is_latched_only_when_the_slot_matches_the_saved_seed() {
        let mut snap = SynthesisSnapshot {
            rng_state: 0xabc,
            saved_seed: 0xabc,
            ..Default::default()
        };
        assert!(seed_latched(&snap));
        snap.rng_state = 0xabd;
        assert!(!seed_latched(&snap));
    }

    /// The search response reports the same tally the staleness poll reads, so
    /// the poll can compare them; a synthesis moves nothing else it can see.
    #[test]
    fn synth_count_totals_the_pair_counters() {
        let mut snap = SynthesisSnapshot::default();
        assert_eq!(synth_count(&snap), 0);
        snap.pair_counters.insert(11, 2);
        snap.pair_counters.insert(22, 5);
        assert_eq!(synth_count(&snap), 7);
    }

    fn result(trait1: u32, trait2: Option<u32>, lucky: bool) -> Prediction {
        Prediction {
            trait1,
            trait2,
            lucky,
        }
    }

    /// A same-level copy of the result pair is redundant material.
    #[test]
    fn redundant_material_same_pair_same_level() {
        let r = result(0x200, Some(0x300), false); // normal roll -> level 11
        let s = sigil(1, 0x200, 11, 0x300, 11, 5);
        assert!(is_redundant_material(&r, &s));
    }

    /// Trait order does not matter — a B+A sigil is the same item as the A+B result.
    #[test]
    fn redundant_material_ignores_trait_order() {
        let r = result(0x200, Some(0x300), false);
        let s = sigil(1, 0x300, 11, 0x200, 11, 5);
        assert!(is_redundant_material(&r, &s));
    }

    /// A lower-level copy is NOT redundant: pairing it can roll the level-15
    /// upgrade, so it stays valid material. This is the require_lucky case —
    /// the result is level 15, and a level-11 A+B in the box is still useful.
    #[test]
    fn redundant_material_keeps_lower_level_copy() {
        let lucky = result(0x200, Some(0x300), true); // lucky roll -> level 15
        let level_11 = sigil(1, 0x200, 11, 0x300, 11, 5);
        assert!(!is_redundant_material(&lucky, &level_11));
        // But a level-15 copy of a level-15 result IS redundant.
        let level_15 = sigil(2, 0x200, 15, 0x300, 15, 5);
        assert!(is_redundant_material(&lucky, &level_15));
    }

    /// A higher-level copy is redundant too: making a level-11 A+B when you
    /// already own a level-15 A+B is a pure downgrade.
    #[test]
    fn redundant_material_hides_higher_level_downgrade() {
        let normal = result(0x200, Some(0x300), false); // normal roll -> level 11
        let level_15 = sigil(1, 0x200, 15, 0x300, 15, 5);
        assert!(is_redundant_material(&normal, &level_15));
    }

    /// Different traits are never redundant.
    #[test]
    fn redundant_material_ignores_other_pairs() {
        let r = result(0x200, Some(0x300), false);
        let s = sigil(1, 0x200, 11, 0x400, 11, 5);
        assert!(!is_redundant_material(&r, &s));
    }

    /// A single-trait result can't equal a two-trait material sigil.
    #[test]
    fn redundant_material_single_trait_result() {
        let r = result(0x200, None, false);
        let s = sigil(1, 0x200, 11, 0x300, 11, 5);
        assert!(!is_redundant_material(&r, &s));
    }

    /// End to end: two level-11 copies of the (0x200,0x300) pair. Their one
    /// pairing predicts that same pair at level 11 (rng chosen below), so the
    /// result is a sigil you already own — search() must drop it even though
    /// the traits match the query.
    #[test]
    fn search_drops_pair_whose_result_you_already_own() {
        let snap = SynthesisSnapshot {
            rng_state: 4,
            saved_seed: 1,
            sigils: vec![
                sigil(1, 0x200, 11, 0x300, 11, 5),
                sigil(2, 0x200, 11, 0x300, 11, 9),
            ],
            ..Default::default()
        };
        // Guard the fixture: the pair must genuinely predict the (0x200,0x300)
        // pair at level 11, so its absence below is the redundancy filter at
        // work and not an accidental non-match.
        let p = predict(&snap, &snap.sigils[0], &snap.sigils[1]);
        assert!(
            is_redundant_material(&p, &snap.sigils[0]),
            "fixture must produce a redundant pair; got {p:?}"
        );
        let q = SynthesisQuery {
            trait1: 0x200,
            trait2: Some(0x300),
            any_order: true,
            require_lucky: false,
        };
        let (matches, tested) = search(&snap, &q);
        assert_eq!(tested, 1); // the pair was predicted...
        assert!(matches.is_empty()); // ...but dropped as redundant.
    }
}
