use std::sync::atomic::{AtomicU32, Ordering};

use anyhow::{anyhow, Result};
use protocol::Message;
use retour::static_detour;

use crate::{
    event,
    hooks::{
        diag::{read_ptr_guarded, read_u32_guarded},
        endless::{ENDLESS_FLOW_TYPE, FLOW_TYPE_OFFSET},
        ffi::{QuestState, QUEST_ELAPSED_TIME_OFFSET, QUEST_ID_OFFSET},
        globals::QUEST_STATE_PTR,
    },
    process::Process,
};

type OnLoadQuestStateFunc = unsafe extern "system" fn(*const usize) -> usize;
// v2.0.2: the result-screen handler is a TWO-argument function `fn(rcx=ptr, edx=u32)`.
// It was previously (mis)declared as one argument; calling the detour tail with only
// one argument left the second register garbage and crashed the game inside the real
// function (access violation). See ON_SHOW_RESULT_SCREEN_SIG below.
type OnShowResultScreenFunc = unsafe extern "system" fn(*const usize, u32) -> usize;

static_detour! {
    static OnLoadQuestState: unsafe extern "system" fn(*const usize) -> usize;
    static OnShowResultScreen: unsafe extern "system" fn(*const usize, u32) -> usize;
}

// v2.0.2: on_load_quest_state is FUN_14063ecb0 (rva 0x63ecb0), a clean 1-arg entry
// `fn(rcx)` — confirmed via Ghidra (prologue `mov rsi,rcx; mov eax,[rcx+0xdc8]`, then an
// FNV-1a hash + quest-table lookup; only rcx is used). This call-follow sig still
// resolves correctly to that entry (the `call` at rva 0x1bfd0bd, its sole caller).
const ON_LOAD_QUEST_STATE: &str =
    "48 8b 0d ? ? ? ? e8 $ { ' } c5 fb 12 ? ? ? ? ? c5 f8 11 ? ? ? ? ? c5 f8 11 ? ? ? ? ? c7 87";
// v2.0.2: on_show_result_screen is FUN_1403f1330 (rva 0x3f1330), a TWO-arg function
// `fn(rcx=StateMgr*, edx=u32 resultType<0x13)`. The old call-follow sig resolved to a
// CALLEE of this function (the helper @0x6238f0) — not the real entry — and hooking that
// callee with the wrong arity crashed the game. This signature instead lands directly on
// the true entry: the preceding function's `ret` (c3) + int3 padding, then the entry
// prologue, with the cursor (') placed exactly at 0x3f1330. Verified unique (1 match)
// resolving to 0x3f1330 via the sigscan harness.
const ON_SHOW_RESULT_SCREEN_SIG: &str =
    "c3 cc cc cc cc ' 41 57 41 56 41 54 56 57 53 48 81 ec 98 00 00 00 83 fa 13";

/// Result-type enum values (arg2 of FUN_1403f1330) that mark the END of a quest.
/// Confirmed live: 0/3/4 at load, 5 = the genuine quest-complete result screen,
/// 6 AND 7 are mid-mission noise. Type 7 was briefly treated as a quest end (it
/// appeared to terminate an Endless Ragnarok quest), but three live captures show
/// combat (SBA attempts) CONTINUING after every type-7 — including one where the
/// genuine type-5 followed 38s later, which split that quest into two saved logs.
/// The router itself treats 6/7 as siblings (`(type & ~1) == 6` guard), and the
/// decompile shows it's a per-screen voice/banner cue table, not a quest-clear
/// flag. The quest that looked like it "ended with 7" actually ended with NO
/// result screen at all (fail/retire) — that boundary is now covered by the
/// quest-load cut in OnLoadQuestHook below, not by guessing at result types.
const RESULT_TYPES_QUEST_END: [u32; 1] = [5];

/// Called while loading into a quest.
#[derive(Clone)]
pub struct OnLoadQuestHook {
    tx: event::Tx,
}

impl OnLoadQuestHook {
    pub fn new(tx: event::Tx) -> Self {
        OnLoadQuestHook { tx }
    }

    pub fn setup(&self, process: &Process) -> Result<()> {
        let cloned_self = self.clone();

        if let Ok(on_load_quest_state) = process.search_address(ON_LOAD_QUEST_STATE) {
            #[cfg(feature = "console")]
            println!("Found on load quest state");

            unsafe {
                let func: OnLoadQuestStateFunc = std::mem::transmute(on_load_quest_state);
                OnLoadQuestState.initialize(func, move |a1| cloned_self.run(a1))?;
                OnLoadQuestState.enable()?;
            }
            // Only now does a null QUEST_STATE_PTR mean "no quest has loaded"
            // rather than "nothing is watching" — see `in_quest_from_flow`.
            QUEST_TRACKING_LIVE.store(true, Ordering::Relaxed);
        } else {
            return Err(anyhow!("Could not find on_load_quest_state"));
        }

        Ok(())
    }

    fn run(&self, a1: *const usize) -> usize {
        #[cfg(feature = "console")]
        println!("on load quest state");

        // hookdiag probes budget per QUEST, not per session: the 2026-07-18 online run
        // proved the one-shot budgets (stun_scan's 64 targets, ARDIAG's 64 actors) get
        // exhausted by town/solo play before the interesting quest ever loads.
        #[cfg(feature = "hookdiag")]
        {
            super::damage::reset_stun_scan_budget();
            super::player::reset_ardiag_seen();
            super::stunnet::reset_budget();
        }

        // Quest-load boundary cut (v2.0.2). The area-enter hook no longer installs, so
        // this is the only reliable between-quest cut point. A quest that ends WITHOUT
        // the type-5 result screen (fail, retire — live-confirmed to emit nothing)
        // would otherwise keep its encounter open and merge into the next quest's log.
        // Emitting OnAreaEnter here lets the parser save any in-progress encounter
        // (on_area_enter_event) and start the next one. The quest id read here is the
        // INCOMING quest's: a1+0xDC8 is populated by the caller before this function
        // runs (the loader below READS it — FNV-hashes it for the quest-table lookup),
        // so the parser must stamp it on the NEW encounter, never on the one it is
        // saving (that one keeps the id from its own load; getting this backwards
        // labeled failed quests with the quest that was just started). Reads are
        // guarded: a garbage id on a damage-less encounter is harmless, a bad deref
        // inside a hook freezes the game.
        //
        // Conflux room loads must NOT emit this: each room is its own quest load, and
        // an area-enter would finalize the active run at every room boundary. The
        // reception dispatcher runs before the quest load (live-verified ordering), so
        // an EndlessMode flow already sitting in the manager slot means "room load" —
        // rooms are cut by ConfluxRoomEnter instead (endless.rs).
        let reception_flow = unsafe { a1.byte_add(0x210).read() };
        let flow_type = read_u32_guarded(reception_flow, FLOW_TYPE_OFFSET);
        if flow_type != ENDLESS_FLOW_TYPE {
            let incoming_quest_state = a1 as usize;
            let _ = self.tx.send(Message::OnAreaEnter(protocol::AreaEnterEvent {
                last_known_quest_id: read_u32_guarded(incoming_quest_state, QUEST_ID_OFFSET),
                last_known_elapsed_time_in_secs: read_u32_guarded(
                    incoming_quest_state,
                    QUEST_ELAPSED_TIME_OFFSET,
                ),
            }));
        }

        let ret = unsafe { OnLoadQuestState.call(a1) };
        // v2.0.2: the pre-2.0 QuestState sub-struct at manager+0x1D8 is gone — the
        // manager singleton IS the block, and its fields are absolute offsets from
        // `a1` (see ffi::QuestState). Confirmed via Ghidra decompile of FUN_14063ecb0
        // (this hooked function): it reads the quest id as `*(uint*)(rcx + 0xdc8)` and
        // FNV-1a-hashes it for the quest-table lookup; its caller (FUN_141bfcdd0)
        // validates the same dword with a quest-id mask (`& 0xf00000`). The old +0x1D8
        // slot now holds a static POINTER — reading it as a u32 produced the constant
        // bogus id 0xFADBB940 stamped on every saved log.
        let quest_state_ptr = a1 as *mut QuestState;

        if quest_state_ptr.is_null() {
            return ret;
        }

        QUEST_STATE_PTR.store(quest_state_ptr, std::sync::atomic::Ordering::Relaxed);

        // A fresh quest restarts the timer from 0; re-arm the publish latch so
        // the new quest's first tick is never swallowed as a duplicate.
        reset_elapsed_time_latch();
        // Quest boundary: drop the previous fight's tracked enemies (their
        // specified pointers are dead) and re-arm the link-time latch.
        super::battle::reset();

        // NOTE: the Conflux ROOM-ENTER signal is emitted by the reception-flow dispatcher
        // (hooks/endless.rs), NOT here — that hook fires once per room with the manager
        // pointer the parser needs for run identity. This hook stores QUEST_STATE_PTR
        // (above) for the quest-complete path and emits the between-quest boundary cut
        // (before the original call, above) for NON-Conflux loads.

        // Conflux/EndlessMode instrumentation (hookdiag-only). `a1` is the stage-quest
        // manager: QuestState lives at +0x1D8 and the reception-flow singleton slot at
        // +0x210 (see FUN_140638690 / hooks/endless.rs). Each Conflux ROOM is an isolated
        // quest load, so this fires once per room; the reception-flow pointer tells us
        // whether we're inside an EndlessMode run, and the wide u32 scan lets a playthrough
        // reveal which field is the room/run counter (whatever increments room→room).
        #[cfg(feature = "hookdiag")]
        {
            let quest_id = unsafe { (*quest_state_ptr).quest_id };
            let reception_flow = unsafe { a1.byte_add(0x210).read() };
            crate::hooks::diag::ev!(
                "endless_quest_load",
                "quest_id={quest_id:#x} reception_flow={reception_flow:#x}"
            );
            // `a1` (the stage-quest manager) persists across rooms, so the room/run counter is
            // a field that increments in place — use the delta probe so each room load logs
            // exactly what CHANGED since the previous room, not a full snapshot every time.
            crate::hooks::diag::probe_u32_window_delta("quest_load", a1 as usize, 0x400);
        }

        ret
    }
}

/// Called whenever the result screen is shown for the quest.
#[derive(Clone)]
pub struct OnQuestCompleteHook {
    tx: event::Tx,
}

impl OnQuestCompleteHook {
    pub fn new(tx: event::Tx) -> Self {
        OnQuestCompleteHook { tx }
    }

    pub fn setup(&self, process: &Process) -> Result<()> {
        let cloned_self = self.clone();

        if let Ok(on_show_result_screen) = process.search_address(ON_SHOW_RESULT_SCREEN_SIG) {
            #[cfg(feature = "console")]
            println!("Found on show result screen");

            unsafe {
                let func: OnShowResultScreenFunc = std::mem::transmute(on_show_result_screen);
                OnShowResultScreen.initialize(func, move |a1, a2| cloned_self.run(a1, a2))?;
                OnShowResultScreen.enable()?;
            }
        } else {
            return Err(anyhow!("Could not find on_show_result_screen"));
        }

        Ok(())
    }

    // a1 = state-manager pointer (rcx); a2 = result-type enum (edx, < 0x13). We only
    // observe here and pass both through unchanged, so the real handler runs with the
    // arguments it expects (passing one argument crashed the game in v2.0.2).
    //
    // a2 is a result-type enum (0..=0x13). FUN_1403f1330 is a broad result/state router
    // that runs for MANY result types — NOT only on quest completion — so firing
    // OnQuestComplete unconditionally stopped and saved the encounter mid-battle (the
    // parser treats OnQuestComplete as "quest cleared -> stop + save").
    //
    // Live captures settled the values: types 0/3/4 appear at load, 6 AND 7 fire
    // mid-mission (combat provably continued after every observed 7), and **type 5 is
    // the genuine quest-complete** result screen. Gate strictly on
    // RESULT_TYPES_QUEST_END (see its doc for the type-7 post-mortem). Quests that end
    // with no result screen at all (fail/retire) are cut by the quest-load boundary in
    // OnLoadQuestHook instead.
    fn run(&self, a1: *const usize, a2: u32) -> usize {
        #[cfg(feature = "console")]
        println!("on show result screen (result_type={a2})");
        crate::hooks::diag::ev!("result_screen", "result_type={a2}");

        if RESULT_TYPES_QUEST_END.contains(&a2) {
            let quest_state_ptr = QUEST_STATE_PTR.load(Ordering::Relaxed);

            // If the quest state was never captured (e.g. we were injected mid-quest,
            // so on_load_quest_state hasn't fired yet), still send the completion with
            // quest_id 0: cutting + saving the encounter at the boundary matters more
            // than labeling it, and the parser treats 0 as "id unknown".
            let (quest_id, timer) = if quest_state_ptr.is_null() {
                (0, 0)
            } else {
                #[cfg(feature = "console")]
                println!("quest_state_ptr: {:p}", quest_state_ptr);

                let quest_state = unsafe { quest_state_ptr.read() };
                (quest_state.quest_id, quest_state.elapsed_time)
            };

            // IGT cross-check. The timer is now read at mgr+0xAC8 (see
            // ffi::QuestState); the earlier +0x64C-from-the-old-base read was
            // disproven by the 2026-07-15 session, whose scan started AT the old
            // base and so never covered the real field. This scan starts at the
            // manager itself and covers both, logging u32s in a plausible timer
            // range (seconds ~ hundreds, frames ~ tens of thousands, ms ~ hundreds
            // of thousands) so one live quest can confirm 0xAC8 against the
            // on-screen clear time.
            #[cfg(feature = "hookdiag")]
            {
                let base = quest_state_ptr as usize;
                let freeze = read_u32_guarded(base, 0xADC) & 0xFF;
                let mut dump = String::new();
                for off in (0usize..0x1600).step_by(4) {
                    let v = read_u32_guarded(base, off);
                    if (2..30_000_000).contains(&v) {
                        dump.push_str(&format!("+{off:#x}={v} "));
                    }
                }
                crate::hooks::diag::ev!(
                    "quest_end_igt",
                    "quest_id={quest_id:#x} elapsed@0xAC8={timer} freeze={freeze} candidates: {dump}"
                );
            }

            let _ = self
                .tx
                .send(Message::OnQuestComplete(protocol::QuestCompleteEvent {
                    quest_id,
                    elapsed_time_in_secs: timer,
                }));
        }

        unsafe { OnShowResultScreen.call(a1, a2) }
    }
}

/// Fires the retire/abandon boundary. Hooks the game's retire-select setter
/// (FUN_1406fb2f0, rva 0x6fb2f0 in v2.0.2): `fn(cl = bool isRetire)`. It is the
/// tail-call target of `ui::fsm::action::SetPlayerRetireSelect::execute`
/// (vtable-confirmed) and, when called with true, itself performs the quit work —
/// stores the retiring quest's id into the play-history block and requests the
/// town transition — so a `true` call IS the player's confirmed "abandon quest".
/// Quests ended this way show no result screen; without this cut the log sat open
/// (invisible) until the next quest load. Ghidra decompile confirms the single
/// byte-sized argument; the entry signature anchors on the unique
/// `mov [rip+..], cl; test cl, cl` global-store prologue (1 sigscan match).
pub struct OnQuestRetireHook {
    tx: event::Tx,
}

type OnSetRetireSelectFunc = unsafe extern "system" fn(u8);

static_detour! {
    static OnSetRetireSelect: unsafe extern "system" fn(u8);
}

const ON_SET_RETIRE_SELECT_SIG: &str =
    "cc cc ' 48 83 ec 28 88 0d ? ? ? ? 84 c9 0f 84 ? ? 00 00 b1 01 b2 01";

impl OnQuestRetireHook {
    pub fn new(tx: event::Tx) -> Self {
        OnQuestRetireHook { tx }
    }

    pub fn setup(&self, process: &Process) -> Result<()> {
        let tx = self.tx.clone();

        if let Ok(on_set_retire_select) = process.search_address(ON_SET_RETIRE_SELECT_SIG) {
            #[cfg(feature = "console")]
            println!("Found on set retire select");

            unsafe {
                let func: OnSetRetireSelectFunc = std::mem::transmute(on_set_retire_select);
                OnSetRetireSelect.initialize(func, move |is_retire| Self::run(&tx, is_retire))?;
                OnSetRetireSelect.enable()?;
            }
        } else {
            return Err(anyhow!("Could not find on_set_retire_select"));
        }

        Ok(())
    }

    fn run(tx: &event::Tx, is_retire: u8) {
        #[cfg(feature = "console")]
        println!("on set retire select (is_retire={is_retire})");
        crate::hooks::diag::ev!("retire_select", "is_retire={is_retire}");

        // false = the cancel/no branch of the same FSM — not a quest end.
        if is_retire != 0 {
            // Boundary before the original runs its teardown. quest_id is a
            // fallback only (0 = unknown); the parser prefers the id stamped on
            // the encounter at its own load.
            let quest_state_ptr = QUEST_STATE_PTR.load(Ordering::Relaxed);
            let quest_id = if quest_state_ptr.is_null() {
                0
            } else {
                unsafe { (*quest_state_ptr).quest_id }
            };
            let _ = tx.send(Message::OnQuestFail(protocol::OnQuestFailEvent {
                quest_id,
            }));
        }

        unsafe { OnSetRetireSelect.call(is_retire) }
    }
}

/// Fires the WIPE (party-death fail) boundary — the quest end the retire hook
/// cannot see: a wiped quest never sets the retire flag, shows no result screen,
/// and (2026-07-19 live capture) fires NO distinctive function-level event at the
/// fail screen (the MenuGameOver UI is preloaded ~1.1s after every quest load;
/// ResultRetryDialog::execute never runs).
///
/// Instead this hooks the quest sequence tick (FUN_14062bbc0, rva 0x62bbc0,
/// 1-arg per Ghidra decompile — the per-frame driver that also reads the flow
/// state at +0x2d8) and polls the quest-flow state machine for a TRANSITION into
/// the end state. Live-captured lifecycle (both a wipe and an abandon):
///   load 0x27→0x28→0x29→0x1→0x3→0x4→0x6, start 0x8→0x9→0xe→0xf,
///   gameplay 0x2b→0xc, then 0xc→**0x1e**, then the flow is destroyed (town).
/// 0x1e was entered on the wipe with no other signal, and 16ms AFTER the
/// retire-select on the abandon — it is the shared "quest ending without a
/// result screen" state. Emitting OnQuestFail on entry into 0x1e is safe even
/// when redundant: after the retire hook (or a type-5 clear) already stopped the
/// parser, the extra event is a no-op (the parser only saves when InProgress).
pub struct OnQuestFlowEndHook {
    tx: event::Tx,
}

type QuestSequenceTickFunc = unsafe extern "system" fn(*const usize) -> usize;

static_detour! {
    static QuestSequenceTick: unsafe extern "system" fn(*const usize) -> usize;
}

#[cfg(any(feature = "eject", test))]
pub(super) fn disable() {
    super::disable_quiet("OnLoadQuestState", &OnLoadQuestState);
    super::disable_quiet("OnShowResultScreen", &OnShowResultScreen);
    super::disable_quiet("OnSetRetireSelect", &OnSetRetireSelect);
    super::disable_quiet("QuestSequenceTick", &QuestSequenceTick);
}

// Ret-padding + prologue with the distinguishing AVX spill bytes (1 sigscan match).
const QUEST_SEQUENCE_TICK_SIG: &str =
    "cc cc cc cc ' 55 41 57 41 56 41 55 41 54 56 57 53 48 81 ec 98 03 00 00 48 8d ac 24 80 00 00 00 c5 78 29 bd 00 03 00 00 c5 78 29 b5 f0 02 00 00 c5 78 29 ad e0 02 00 00 c5 78 29 a5 d0 02 00 00 c5 78 29 9d c0 02 00 00 c5 79 7f 95 b0 02 00 00";

/// Flow state entered when a quest ends with no result screen (wipe/abandon).
const FLOW_STATE_QUEST_END_UNSIGNALED: u32 = 0x1e;
/// Sentinel for "no flow object" (in town / between quests).
const NO_FLOW: u32 = 0xffff_ffff;
static LAST_FLOW_STATE: AtomicU32 = AtomicU32::new(NO_FLOW);

/// Last in-game quest timer value published to the parser, so the per-frame
/// tick only sends an event when the whole-second counter actually moves
/// (~1 message/sec instead of ~60). `u32::MAX` = nothing published yet.
static LAST_ELAPSED_TIME: AtomicU32 = AtomicU32::new(u32::MAX);

/// Upper bound on a believable quest timer, in seconds. Quests cap well below
/// this; anything larger means the manager slot is stale or mid-teardown, and
/// publishing it would poison the DPS denominator.
const MAX_PLAUSIBLE_ELAPSED_SECS: u32 = 24 * 60 * 60;

/// Clears the published-timer latch so the next quest's first tick is always
/// sent, even if it happens to land on the same second as the last one.
pub(super) fn reset_elapsed_time_latch() {
    LAST_ELAPSED_TIME.store(u32::MAX, Ordering::Relaxed);
}

impl OnQuestFlowEndHook {
    pub fn new(tx: event::Tx) -> Self {
        OnQuestFlowEndHook { tx }
    }

    pub fn setup(&self, process: &Process) -> Result<()> {
        let tx = self.tx.clone();

        if let Ok(quest_sequence_tick) = process.search_address(QUEST_SEQUENCE_TICK_SIG) {
            #[cfg(feature = "console")]
            println!("Found quest sequence tick");

            unsafe {
                let func: QuestSequenceTickFunc = std::mem::transmute(quest_sequence_tick);
                QuestSequenceTick.initialize(func, move |a1| {
                    Self::poll_flow_state(&tx);
                    // Battle-state transitions (link time, enemy modes) ride
                    // the same per-frame tick — see hooks/battle.rs.
                    super::battle::poll(&tx);
                    QuestSequenceTick.call(a1)
                })?;
                QuestSequenceTick.enable()?;
            }
        } else {
            return Err(anyhow!("Could not find quest_sequence_tick"));
        }

        Ok(())
    }

    /// Two guarded reads per frame off the quest manager (QUEST_STATE_PTR):
    /// the flow state at +0x210 → +0x2d8, and the in-game quest timer.
    ///
    /// Flow state: emit only on a transition into the end state from a real
    /// in-quest state (NO_FLOW → anything is a (re)load, never an end).
    ///
    /// Timer: the parser needs IGT ticking during the fight (it is the live
    /// meter's DPS denominator), not just the frozen value at quest end, so
    /// publish it whenever the whole-second counter moves. This is the only
    /// per-frame place that already holds the manager pointer.
    fn poll_flow_state(tx: &event::Tx) {
        // QUEST_STATE_PTR is the quest manager itself, so every offset below is
        // measured straight from it (see ffi::QuestState).
        let mgr = QUEST_STATE_PTR.load(Ordering::Relaxed) as usize;
        if mgr == 0 {
            return;
        }

        let elapsed = read_u32_guarded(mgr, QUEST_ELAPSED_TIME_OFFSET);
        if elapsed <= MAX_PLAUSIBLE_ELAPSED_SECS
            && LAST_ELAPSED_TIME.swap(elapsed, Ordering::Relaxed) != elapsed
        {
            let _ = tx.send(Message::OnQuestElapsedTime(
                protocol::QuestElapsedTimeEvent {
                    elapsed_time_in_secs: elapsed,
                },
            ));
        }

        let state = match read_ptr_guarded(mgr, 0x210) {
            Some(flow) if flow != 0 => read_u32_guarded(flow, 0x2d8),
            _ => NO_FLOW,
        };
        let last = LAST_FLOW_STATE.swap(state, Ordering::Relaxed);
        if last == state {
            return;
        }
        crate::hooks::diag::ev!("flow_state", "old={last:#x} new={state:#x}");

        if state == FLOW_STATE_QUEST_END_UNSIGNALED && last != NO_FLOW {
            #[cfg(feature = "console")]
            println!("quest flow entered end state 0x1e (fail/abandon boundary)");

            let quest_id = read_u32_guarded(mgr, QUEST_ID_OFFSET);
            let _ = tx.send(Message::OnQuestFail(protocol::OnQuestFailEvent {
                quest_id,
            }));
        }
    }
}

/// The quest-flow singleton slot on the quest manager — the same link the load
/// hook reads off its own argument and [`OnQuestFlowEndHook::poll_flow_state`]
/// polls per frame. The flow object exists for exactly as long as a quest does.
const QUEST_FLOW_OFFSET: usize = 0x210;

/// Set once the quest-load detour is installed, which is what makes a null
/// [`QUEST_STATE_PTR`] meaningful: with the detour live, "no manager" really is
/// "no quest has loaded", whereas without it we simply cannot tell.
static QUEST_TRACKING_LIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Whether the game is inside a quest, decided from the observable state.
///
/// Fails OPEN on every "cannot tell" input. A gate that fails closed would
/// silently delete a whole feature's worth of rows after a patch moved an
/// offset — no error, no log line, just permanently empty tables — which is a
/// far worse failure than paying for some events in town.
fn in_quest_from_flow(tracking_live: bool, manager: usize, flow: Option<usize>) -> bool {
    if !tracking_live {
        // The load detour never installed, so neither the manager pointer nor
        // the flow slot below means anything.
        return true;
    }
    if manager == 0 {
        // Tracking is live and no quest has ever loaded. The one case this
        // gets wrong is a mid-quest injection, which loses statuses until the
        // next quest load — the same partial-capture the encounter itself has.
        return false;
    }
    // `None` is an unreadable slot, not an absent flow: fail open.
    flow.map_or(true, |flow| flow != 0)
}

/// Whether the game is currently inside a quest. Two guarded reads, cheap
/// enough to sit in front of a high-rate hook's emit path.
pub(crate) fn in_quest_now() -> bool {
    let manager = QUEST_STATE_PTR.load(Ordering::Relaxed) as usize;
    let flow = (manager != 0)
        .then(|| read_ptr_guarded(manager, QUEST_FLOW_OFFSET))
        .flatten();
    in_quest_from_flow(QUEST_TRACKING_LIVE.load(Ordering::Relaxed), manager, flow)
}

#[cfg(test)]
mod gate_tests {
    use super::in_quest_from_flow;

    #[test]
    fn a_destroyed_flow_object_is_not_a_quest() {
        // In town the quest manager survives but its flow object is destroyed,
        // so the slot reads a clean null. That is the state the status hooks
        // must stay quiet in — it is the whole point of the gate.
        assert!(!in_quest_from_flow(true, 0x1000, Some(0)));
    }

    #[test]
    fn a_live_flow_object_is_a_quest() {
        assert!(in_quest_from_flow(true, 0x1000, Some(0x1234_5678)));
    }

    #[test]
    fn no_quest_manager_yet_is_not_a_quest() {
        assert!(!in_quest_from_flow(true, 0, None));
    }

    #[test]
    fn an_unreadable_slot_fails_open() {
        assert!(in_quest_from_flow(true, 0x1000, None));
    }

    #[test]
    fn an_uninstalled_load_detour_fails_open() {
        // Without the detour there is no manager pointer to read, so the null
        // above must NOT be read as "in town" — that would gate the feature off
        // permanently the day the load signature breaks.
        assert!(in_quest_from_flow(false, 0, None));
    }
}
