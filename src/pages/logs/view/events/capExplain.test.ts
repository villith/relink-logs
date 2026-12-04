import { describe, expect, it } from "vitest";

import type { Sigil } from "@/types";

import { explainCapHit, type ExplainInput, type ExplainLine, type ExplainSection } from "./capExplain";
import type { CapLoadout } from "./capSources";

const DMG_CAP_TRAIT = 0xdc584f60;
const FATEBREAKER_TRAIT = 0xd029fe08;
const OM_NORMAL = 0x06595c52;
const SUMMON_BONUS_NORMAL = 0x9245dfa4;

const sigil = (traitId: number, level: number): Sigil => ({
  firstTraitId: traitId,
  firstTraitLevel: level,
  secondTraitId: 0,
  secondTraitLevel: 0,
  sigilId: 1,
  equippedCharacter: 0,
  sigilLevel: 1,
  acquisitionCount: 0,
  notificationEnum: 0,
});

const loadout = (over: Partial<CapLoadout> = {}): CapLoadout => ({
  sigils: [],
  summons: [],
  weaponState: null,
  weaponInfo: null,
  overmasteryInfo: null,
  ...over,
});

/** A normal-attack hit by Pl0300 at a rate the shipped ladder brackets. */
const input = (over: Partial<ExplainInput> = {}): ExplainInput => ({
  hit: {
    damage: 152_737,
    damage_cap: 152_737,
    base_damage: 400_000,
    attack_rate: 0.54,
    class_flags: 0x1,
    flags: 0,
    instance_snapshot: null,
    record_snapshot: null,
  },
  characterType: "Pl0300",
  ...over,
});

const section = (sections: ExplainSection[], key: string): ExplainSection => {
  const found = sections.find((entry) => entry.key === key);
  if (found === undefined) throw new Error(`no "${key}" section in [${sections.map((s) => s.key).join(", ")}]`);
  return found;
};

const line = (sections: ExplainSection[], sectionKey: string, lineKey: string): ExplainLine => {
  const lines = section(sections, sectionKey).lines;
  const found = lines.find((entry) => entry.key === lineKey);
  if (found === undefined) throw new Error(`no "${lineKey}" line in [${lines.map((l) => l.key).join(", ")}]`);
  return found;
};

describe("explainCapHit sections", () => {
  it("lays the derivation out in the order the game computes it", () => {
    expect(explainCapHit(input()).map((entry) => entry.key)).toEqual(["class", "base", "capup", "clamp", "postcap"]);
  });
});

describe("the class section", () => {
  it("decodes every class bit the builder tests, including the absent ones", () => {
    const sections = explainCapHit(input({ hit: { ...input().hit, class_flags: 0x50010 } }));
    expect(line(sections, "class", "flags").value).toEqual({ kind: "hex", value: 0x50010 });
    expect(line(sections, "class", "bit-summon").value).toEqual({ kind: "verdict", value: false });
    expect(line(sections, "class", "bit-arts").value).toEqual({ kind: "verdict", value: true });
    expect(line(sections, "class", "bit-skill").value).toEqual({ kind: "verdict", value: true });
    // Both set: the builder's arts branch jumps past the skill assignment.
    expect(line(sections, "class", "resolved").value).toEqual({ kind: "text", value: "sba" });
  });

  it("resolves a bare hit to the normal class", () => {
    expect(line(explainCapHit(input()), "class", "resolved").value).toEqual({ kind: "text", value: "normal" });
  });

  it("says the class was never captured rather than guessing normal", () => {
    const sections = explainCapHit(input({ hit: { ...input().hit, class_flags: null } }));
    expect(section(sections, "class").unavailableKey).not.toBeNull();
    expect(line(sections, "class", "resolved").value).toEqual({ kind: "absent" });
  });
});

describe("the base cap section", () => {
  it("names the map and key the curve was looked up by", () => {
    const sections = explainCapHit(input());
    expect(line(sections, "base", "map").value).toEqual({ kind: "text", value: "normal" });
    // Pl0300's hash, which is what the shipped ladder maps are keyed by.
    expect(line(sections, "base", "curve-key").value).toEqual({ kind: "text", value: "079df0cc" });
  });

  it("routes a summon hit to the shared SO0000 curve regardless of class", () => {
    const sections = explainCapHit(input({ hit: { ...input().hit, class_flags: 0x80 | 0x40000 } }));
    expect(line(sections, "base", "map").value).toEqual({ kind: "text", value: "normal" });
    expect(line(sections, "base", "curve-key").value).toEqual({ kind: "text", value: "58f4dbd4" });
  });

  it("shows the bracketing rows and the substituted lerp it ran", () => {
    const sections = explainCapHit(input());
    expect(line(sections, "base", "branch").value).toEqual({ kind: "text", value: "lerp" });
    expect(line(sections, "base", "lo").value).toEqual({ kind: "text", value: "#5 (0.5, 4999)" });
    expect(line(sections, "base", "hi").value).toEqual({ kind: "text", value: "#6 (0.6, 5999)" });
    expect(section(sections, "base").substituted).toBe("trunc( 4999 + (5999 - 4999) x (0.54 - 0.5) / (0.6 - 0.5) )");
    expect(line(sections, "base", "result").value).toEqual({ kind: "count", value: 5399 });
  });

  it("keeps the pre-truncation value at full precision", () => {
    // The fraction the trunc drops is the whole reason this walk is done in
    // f32, so the panel must not round it away.
    const sections = explainCapHit(input({ hit: { ...input().hit, attack_rate: 0.5555 } }));
    expect(line(sections, "base", "lerped").value).toEqual({ kind: "float", value: Math.fround(5553.9995117188) });
    expect(line(sections, "base", "result").value).toEqual({ kind: "count", value: 5553 });
  });

  it("says WHICH fact was missing when no curve could be chosen", () => {
    expect(section(explainCapHit(input({ characterType: undefined })), "base").unavailableKey).toBe(
      "ui.debug.cap-no-character"
    );
    expect(section(explainCapHit(input({ characterType: "Pl9999" })), "base").unavailableKey).toBe(
      "ui.debug.cap-no-curve"
    );
    const noRate = input({ hit: { ...input().hit, attack_rate: null } });
    expect(section(explainCapHit(noRate), "base").unavailableKey).toBe("ui.debug.cap-no-rate");
  });
});

describe("the cap-up section", () => {
  it("divides the game's own cap by the independent base", () => {
    const sections = explainCapHit(input());
    // 152737 / 5399 - 1 = +2728.99%
    expect(line(sections, "capup", "game").value).toEqual({ kind: "percent", value: 2728.99 });
    expect(section(sections, "capup").substituted).toBe("152737 / 5399 - 1");
  });

  it("scales the base by the captured 2.1.1 multiplier before dividing", () => {
    const sections = explainCapHit(
      input({
        hit: { ...input().hit, damage_cap: 160374 },
        capUp: { normal: 27.29, skill: null, sba: null, mult: Math.fround(0.05) },
      })
    );
    expect(line(sections, "base", "cap-mult").value).toEqual({ kind: "percent", value: 5 });
    expect(line(sections, "base", "scaled-base").value).toEqual({ kind: "float", value: 5668.9497 });
    // On the bare 5399 this cap is K = 2970.44, off every grid point.
    expect(line(sections, "capup", "grid-k").value).toEqual({ kind: "count", value: 2829 });
    expect(line(sections, "capup", "grid-verdict").value).toEqual({ kind: "verdict", value: true });
  });

  it("adds no multiplier lines to a hit whose player has none", () => {
    const keys = section(explainCapHit(input()), "base").lines.map((entry) => entry.key);
    expect(keys).not.toContain("cap-mult");
    expect(keys).not.toContain("scaled-base");
  });

  it("shows the integer-percent grid check with the numbers it used", () => {
    const sections = explainCapHit(input());
    expect(line(sections, "capup", "grid-k").value).toEqual({ kind: "count", value: 2829 });
    expect(line(sections, "capup", "grid-predicted").value).toEqual({ kind: "float", value: 152737.71 });
    expect(line(sections, "capup", "grid-verdict").value).toEqual({ kind: "verdict", value: true });
  });

  it("flags a cap the formula cannot have produced from this base", () => {
    const off = input({ hit: { ...input().hit, damage_cap: 46_773 } });
    expect(line(explainCapHit(off), "capup", "grid-verdict").value).toEqual({ kind: "verdict", value: false });
  });

  describe("the grid transition line", () => {
    // The acting player's observed on-grid K sets, as the events tab's
    // registry hands them over (bucket → K → count). class_flags 0x1 reads
    // the normal bucket.
    const states = (ks: number[]) => new Map([["normal" as const, new Map(ks.map((k) => [k, 1]))]]);

    it("names an off-grid K inside the actor's own bracket", () => {
      // 46,773 at base 5399 is K 866.33, strictly between 800 and 900.
      const off = input({ hit: { ...input().hit, damage_cap: 46_773 }, gridStates: states([800, 900]) });
      expect(line(explainCapHit(off), "capup", "grid-transition").value).toEqual({
        kind: "text",
        value: "transition",
      });
    });

    it("names the settling tail near a single state", () => {
      // 46,758 at base 5399 is K 866.05 — off-grid, within 0.15 of 866.
      const off = input({ hit: { ...input().hit, damage_cap: 46_758 }, gridStates: states([866]) });
      expect(line(explainCapHit(off), "capup", "grid-transition").value).toEqual({
        kind: "text",
        value: "settling",
      });
    });

    it("stays silent without states, outside every bracket, and on-grid", () => {
      const noStates = input({ hit: { ...input().hit, damage_cap: 46_773 } });
      expect(section(explainCapHit(noStates), "capup").lines.some((l) => l.key === "grid-transition")).toBe(false);
      const outside = input({ hit: { ...input().hit, damage_cap: 46_773 }, gridStates: states([2000, 2100]) });
      expect(section(explainCapHit(outside), "capup").lines.some((l) => l.key === "grid-transition")).toBe(false);
      const onGrid = input({ gridStates: states([800, 2900]) });
      expect(section(explainCapHit(onGrid), "capup").lines.some((l) => l.key === "grid-transition")).toBe(false);
    });
  });

  it("itemizes the record into every contributor it considered", () => {
    const sections = explainCapHit(
      input({
        capUp: { normal: 13.13, skill: null, sba: null },
        loadout: loadout({
          sigils: [sigil(FATEBREAKER_TRAIT, 15), sigil(DMG_CAP_TRAIT, 63)],
          summons: [{ summonId: 1, mainTraitId: 0, mainTraitLevel: 0, bonusId: SUMMON_BONUS_NORMAL, bonusLevel: 0 }],
          overmasteryInfo: { overmasteries: [{ id: OM_NORMAL, flags: 1, value: 20 }] },
        }),
      })
    );
    expect(line(sections, "capup", "record").value).toEqual({ kind: "percent", value: 1313 });
    // Every contributor gets its own line, sub-rows OF the record.
    const keys = section(sections, "capup").lines.map((entry) => entry.key);
    expect(keys).toContain(`trait-${FATEBREAKER_TRAIT.toString(16)}`);
    expect(keys).toContain("om-0-06595c52");
    expect(keys).toContain("summon-0-9245dfa4");
    // The DMG Cap trait reads as one of the traits, carrying its real value —
    // it is a trait the player equipped like any other, and splitting it out
    // made the trait list look like it was missing one.
    const dmgCap = line(sections, "capup", `trait-${DMG_CAP_TRAIT.toString(16)}`);
    expect(dmgCap.value).toEqual({ kind: "percent", value: 238 });
    expect(dmgCap.excluded).toBeUndefined();
  });

  it("has no separate DMG Cap term beside the trait list", () => {
    const sections = explainCapHit(input({ loadout: loadout({ sigils: [sigil(DMG_CAP_TRAIT, 63)] }) }));
    expect(section(sections, "capup").lines.map((entry) => entry.key)).not.toContain("dmgcap");
  });

  it("still attributes the DMG Cap trait outside the record", () => {
    // Where it RENDERS changed; what it MEANS did not. The game reads this one
    // trait through its own second lookup, so it is not inside the captured
    // record and must still count against the game total on its own.
    const sections = explainCapHit(input({ loadout: loadout({ sigils: [sigil(DMG_CAP_TRAIT, 63)] }) }));
    const dmgCap = line(sections, "capup", `trait-${DMG_CAP_TRAIT.toString(16)}`);
    expect(dmgCap.source).toEqual({ kind: "key", value: "ui.debug.cap-dmg-cap-source" });
    // 2728.99% game - 238% attributed, with no record captured.
    expect(line(sections, "capup", "unaccounted").value).toEqual({ kind: "percent", value: 2490.99 });
  });

  it("reports the remainder no attributed term explains", () => {
    const sections = explainCapHit(
      input({
        capUp: { normal: 13.13, skill: null, sba: null },
        loadout: loadout({ sigils: [sigil(DMG_CAP_TRAIT, 63)] }),
      })
    );
    // game 2728.99% - record 1313% - DMG Cap 238% = 1177.99%
    expect(line(sections, "capup", "unaccounted").value).toEqual({ kind: "percent", value: 1177.99 });
  });

  it("credits an active channel board node against the game total", () => {
    // pl0300_000c: "DMG Cap +15%", scope always — a FreeWork channel term the
    // oracle sees on every hit, so it is NOT inside the captured record and
    // counts against the game total on its own (log 2573 reconciliation).
    const sections = explainCapHit(
      input({ loadout: loadout({ characterType: "Pl0300", skillboard: [0x0c] }), conditions: {} })
    );
    // game 2728.99% − channel 15% = 2713.99%
    expect(line(sections, "capup", "unaccounted").value).toEqual({ kind: "percent", value: 2713.99 });
    // Rendered beside the record, not as a sub-row of it.
    expect(line(sections, "capup", "board-pl0300_000c-0").depth).toBe(1);
  });

  it("keeps a counted-sigil board node inside the record", () => {
    // pl0300_0023: "+20% per Basic sigil" — static per fight, fused into the
    // captured record at load; it never rides the per-hit channel, so crediting
    // it would double-count. It stays a sub-row OF the record.
    const basic = { ...sigil(0x50079a1c, 1) };
    const sections = explainCapHit(
      input({
        capUp: { normal: 13.13, skill: null, sba: null },
        loadout: loadout({ characterType: "Pl0300", skillboard: [0x23], sigils: [basic, basic, basic] }),
        conditions: {},
      })
    );
    // game 2728.99% − record 1313% only: the counted node's 60% is not credited.
    expect(line(sections, "capup", "unaccounted").value).toEqual({ kind: "percent", value: 1415.99 });
    expect(line(sections, "capup", "board-pl0300_0023-0").depth).toBe(2);
  });

  it("says the record was never captured rather than counting it as zero", () => {
    const sections = explainCapHit(input({ loadout: loadout() }));
    expect(line(sections, "capup", "record").value).toEqual({ kind: "absent" });
    // With nothing attributed, the whole game total is unaccounted for.
    expect(line(sections, "capup", "unaccounted").value).toEqual({ kind: "percent", value: 2728.99 });
  });

  it("has nothing to divide when the ladder could not answer", () => {
    const sections = explainCapHit(input({ characterType: undefined }));
    expect(section(sections, "capup").unavailableKey).not.toBeNull();
  });

  // Bug: capClassOf never tests the summon flag (0x80) and falls through to
  // "normal", so a summon hit's cap-up was explained with the owning PLAYER's
  // own (large) normal-class record and DMG Cap trait — never what a summon
  // actually draws on, which is none of it.
  it("treats a summon hit as having no attributable player record", () => {
    // cap == trunc(base) exactly (the summon-hit ground truth), so the game's
    // own total for this hit is 0%.
    const base = line(explainCapHit(input({ hit: { ...input().hit, class_flags: 0x80 } })), "base", "result").value;
    const baseCount = (base as { kind: "count"; value: number }).value;
    const sections = explainCapHit(
      input({
        hit: { ...input().hit, class_flags: 0x80, damage_cap: baseCount, base_damage: 2_000_000 },
        capUp: { normal: 6.84, skill: 0, sba: 0 },
        loadout: loadout({ sigils: [sigil(DMG_CAP_TRAIT, 63)] }),
      })
    );
    expect(line(sections, "capup", "game").value).toEqual({ kind: "percent", value: 0 });
    // Never the owning player's own (large) normal-class record — not even a
    // "none captured" row keyed against the wrong class.
    expect(line(sections, "capup", "record").value).toEqual({ kind: "absent" });
    expect(line(sections, "capup", "record").source).toEqual({ kind: "key", value: "ui.debug.cap-no-class" });
    // Not even the DMG Cap trait the loadout carries — no rows at all.
    expect(section(sections, "capup").lines.some((l) => l.key.startsWith("trait-"))).toBe(false);
    expect(section(sections, "capup").lines.some((l) => l.key === "record-explained")).toBe(false);
    expect(line(sections, "capup", "unaccounted").value).toEqual({ kind: "percent", value: 0 });
  });

  // Bug: capExplain.ts's unaccounted line never ported capBreakdown.ts's
  // easing relabel, so a mid-ease hit showed a bare "Unaccounted" row right
  // under a "Grid check: no / Eased: transition" line explaining the same gap.
  it("relabels the unaccounted remainder as the easing gap on a mid-ease hit", () => {
    const states = (ks: number[]) => new Map([["normal" as const, new Map(ks.map((k) => [k, 1]))]]);
    // 46,773 at base 5399 is K 866.33, strictly between the states 800/900.
    const off = input({ hit: { ...input().hit, damage_cap: 46_773 }, gridStates: states([800, 900]) });
    expect(line(explainCapHit(off), "capup", "unaccounted").name).toEqual({
      kind: "key",
      value: "ui.debug.cap-easing-gap",
    });
    // A plain grid failure (no states to vouch for it) keeps the old label.
    const noStates = input({ hit: { ...input().hit, damage_cap: 46_773 } });
    expect(line(explainCapHit(noStates), "capup", "unaccounted").name).toEqual({
      kind: "key",
      value: "ui.debug.cap-unaccounted",
    });
    // A clean pass keeps it too.
    expect(line(explainCapHit(input()), "capup", "unaccounted").name).toEqual({
      kind: "key",
      value: "ui.debug.cap-unaccounted",
    });
  });
});

describe("the clamp section", () => {
  it("shows the bound the game clamped to and how far over it the hit was", () => {
    const sections = explainCapHit(input());
    expect(line(sections, "clamp", "precap").value).toEqual({ kind: "count", value: 400_000 });
    expect(line(sections, "clamp", "bound").value).toEqual({ kind: "count", value: 152_737 });
    expect(line(sections, "clamp", "capped").value).toEqual({ kind: "verdict", value: true });
    // 400000 / 152737 = 261.89%
    expect(line(sections, "clamp", "overcap").value).toEqual({ kind: "percent", value: 261.89 });
  });

  it("clamps to the pre-cap base when the hit never reached its cap", () => {
    const under = input({ hit: { ...input().hit, base_damage: 1_000, damage: 1_000 } });
    const sections = explainCapHit(under);
    expect(line(sections, "clamp", "bound").value).toEqual({ kind: "count", value: 1_000 });
    expect(line(sections, "clamp", "capped").value).toEqual({ kind: "verdict", value: false });
  });

  // Bug: this verdict used `base >= cap`, contradicting the Rust authority
  // (`cap_detection::is_capped`), which is strict `>` — a hit exactly at cap
  // is not over it.
  it("is not capped when the pre-cap base sits exactly at the cap", () => {
    const atCap = input({ hit: { ...input().hit, base_damage: 152_737 } }); // damage_cap is 152_737 too
    expect(line(explainCapHit(atCap), "clamp", "capped").value).toEqual({ kind: "verdict", value: false });
  });
});

describe("the post-cap section", () => {
  it("divides the dealt damage by the clamp bound", () => {
    const sections = explainCapHit(input({ hit: { ...input().hit, damage: 305_474 } }));
    expect(line(sections, "postcap", "multiplier").value).toEqual({ kind: "multiplier", value: 2 });
  });

  it("says the three post-cap terms cannot be separated from the log", () => {
    // m1 x m2 + additive: the builder never stores them on the instance, so a
    // panel that split them would be inventing numbers.
    expect(section(explainCapHit(input()), "postcap").noteKey).toBe("ui.debug.cap-postcap-note");
  });
});

describe("a log recorded before the cap capture", () => {
  const old = input({
    hit: {
      damage: 152_737,
      damage_cap: null,
      base_damage: null,
      attack_rate: null,
      class_flags: null,
      flags: 0,
      instance_snapshot: null,
      record_snapshot: null,
    },
  });

  it("marks every derived section unavailable instead of rendering zeroes", () => {
    for (const key of ["base", "capup", "clamp", "postcap"]) {
      expect(section(explainCapHit(old), key).unavailableKey).not.toBeNull();
    }
  });

  it("still reports the one number it does have", () => {
    expect(line(explainCapHit(old), "clamp", "damage").value).toEqual({ kind: "count", value: 152_737 });
  });
});

describe("the predicted cap section (remote hits)", () => {
  /** A remote-shaped hit: a cap-builder hit kind with no logged cap/precap,
   * whose player has a captured store and loadout — the card's own gate. */
  const capless = (over: Partial<ExplainInput> = {}): ExplainInput =>
    input({
      hit: { ...input().hit, damage_cap: null, base_damage: null },
      capUp: { normal: 0.1618, skill: 0.1826, sba: 0.1534 },
      loadout: loadout(),
      predictable: true,
      ...over,
    });

  it("pivots a capless predictable hit to the predicted derivation", () => {
    const sections = explainCapHit(capless());
    expect(sections.map((entry) => entry.key)).toEqual(["class", "base", "predicted", "clamp", "postcap"]);
    const predicted = line(sections, "predicted", "predicted");
    // The card's own arithmetic: trunc(5399 x (1 + 0.1618)) — no DMG Cap
    // trait, no channel terms on an empty loadout.
    expect(predicted.value).toEqual({ kind: "count", value: 6272 });
    expect(predicted.inferred).toBe(true);
    expect(predicted.emphasis).toBe("total");
    expect(line(sections, "predicted", "record").value).toEqual({ kind: "percent", value: 16.18 });
  });

  it("predicts from the base scaled by the 2.1.1 multiplier", () => {
    const sections = explainCapHit(
      capless({ capUp: { normal: 0.1618, skill: 0.1826, sba: 0.1534, mult: Math.fround(0.05) } })
    );
    // trunc(f32(5399 x f32(1.05)) x 1.1618)
    expect(line(sections, "predicted", "predicted").value).toEqual({ kind: "count", value: 6586 });
  });

  it("keeps the bare no-cap bail for a hit kind that never carries a cap", () => {
    const sections = explainCapHit(capless({ predictable: undefined }));
    expect(section(sections, "capup").unavailableKey).toBe("ui.debug.cap-no-cap");
  });

  it("predicts the bare ladder base for a summon-class hit", () => {
    const sections = explainCapHit(capless({ hit: { ...capless().hit, class_flags: 0x80 } }));
    const base = line(sections, "base", "result").value;
    expect(base.kind).toBe("count");
    expect(line(sections, "predicted", "predicted").value).toEqual(base);
    // None of the player's terms apply on the summon path — not even as rows.
    expect(section(sections, "predicted").lines.some((entry) => entry.key === "record")).toBe(false);
  });

  // Bug: the gate checked record/loadout before isSummonClass, even though
  // the summon branch just below never reads either — over-suppressing the
  // section for a summon hit whose owning player has no captured record.
  it("predicts the bare ladder base for a summon hit with no record or loadout at all", () => {
    const sections = explainCapHit(
      capless({ capUp: undefined, loadout: undefined, hit: { ...capless().hit, class_flags: 0x80 } })
    );
    expect(section(sections, "predicted").unavailableKey).toBeNull();
    const base = line(sections, "base", "result").value;
    expect(line(sections, "predicted", "predicted").value).toEqual(base);
  });

  it("declines to predict for a denylisted character", () => {
    const sections = explainCapHit(capless({ characterType: "Pl0600" }));
    expect(section(sections, "predicted").unavailableKey).toBe("ui.debug.cap-pred-denylist");
  });

  it("names the missing store rather than predicting from nothing", () => {
    const sections = explainCapHit(capless({ capUp: undefined }));
    expect(section(sections, "predicted").unavailableKey).toBe("ui.debug.cap-pred-no-record");
  });
});
