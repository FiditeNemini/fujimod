//! Cortex-A7 processors that all stand in counted register loops are held:
//! their turns are accounted instead of run. Held or run, on every CPU
//! engine and however the run is cut into calls, the board passes through
//! the same states.
use super::event_tests::{Drive, IRQS_ON, Program, WFI, board, everything, run_to};
use super::*;
use serde_json::Value;

const IRQS_MASKED: u32 = 0xd3;
/// The counted loops: a nested count down that cleans a data cache by set
/// and way, as a cache flush does, and sums into r10.
const LOOP: [u32; 8] = [
    0xe1a0_1003, // mov r1, r3
    0xe187_2811, // orr r2, r7, r1, lsl r8
    0x0e07_2f5a, // mcreq p15, 0, r2, c7, c10, 2
    0xe251_1001, // subs r1, r1, #1
    0xaaff_fffb, // bge to the orr
    0xe082_a000, // add r10, r2, r0
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fff7, // bge to the mov
];
/// Instructions before the loop.
const PREFIX: u64 = 4;

/// Count down from `rounds` around the loop, then wait for good.
fn counting(rounds: u32) -> Vec<u32> {
    let mut words = vec![
        0xe300_0000 | (rounds >> 12) << 16 | rounds & 0xfff, // movw r0, #rounds
        0xe3a0_3003,                                         // mov r3, #3
        0xe3a0_7007,                                         // mov r7, #7
        0xe3a0_8003,                                         // mov r8, #3
    ];
    words.extend(LOOP);
    words.extend([WFI, 0xeaff_fffd]); // and back to the WFI
    words
}

fn engines() -> Vec<&'static str> {
    let mut engines = vec!["unicorn"];
    if cfg!(all(
        feature = "dynarmic",
        target_arch = "aarch64",
        any(target_os = "linux", target_os = "macos")
    )) {
        engines.push("dynarmic");
    }
    engines
}

/// Entries the board accounted for held loops.
fn held(board: &Board) -> u64 {
    let statistics = board.loop_statistics().unwrap();
    statistics
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|core| core["loop_register_held_instructions"].as_u64())
        .sum()
}

/// Run the programs to `end` board instructions on every engine, with and
/// without holds, in calls of each of `steps` instructions. Every way must
/// pass through the same states at every multiple of `every` instructions.
/// Returns the entries each engine accounted for held loops when holding.
fn check(
    programs: &[(u32, Vec<u32>)],
    line: &[(u64, Drive)],
    end: u64,
    every: u64,
) -> Vec<(&'static str, u64)> {
    let programs: Vec<_> = programs
        .iter()
        .map(|(cpsr, words)| Program {
            cpsr: *cpsr,
            r1: 0,
            words,
        })
        .collect();
    let mut reference: Option<(String, Vec<(Value, Vec<u64>, [u8; 8])>)> = None;
    let mut accounted = vec![];
    for engine in engines() {
        for holds in [false, true] {
            for step in [u64::MAX, 1000, 61] {
                let mut board = board(engine, &programs, line);
                board.set_register_loop_holds(holds);
                let mut states = vec![];
                for total in (every..=end).step_by(every as usize) {
                    run_to(&mut board, total, step);
                    states.push(everything(&board));
                }
                let run = format!("{engine}, holds {holds}, {step} a call");
                if !holds {
                    assert_eq!(held(&board), 0, "{run}");
                } else if step == u64::MAX {
                    accounted.push((engine, held(&board)));
                }
                match &reference {
                    None => reference = Some((run, states)),
                    Some((first, expected)) => {
                        for (at, (state, expected)) in states.iter().zip(expected).enumerate() {
                            assert_eq!(state, expected, "{run} against {first}, state {at}");
                        }
                    }
                }
            }
        }
    }
    accounted
}

/// An engine that admits holds accounted most of the loops' entries.
fn assert_held(accounted: &[(&'static str, u64)], at_least: u64) {
    for &(engine, entries) in accounted {
        if engine == "dynarmic" {
            assert!(entries >= at_least, "{engine} held only {entries} entries");
        }
    }
}

/// Three processors count down different distances. Each leaves its loop at
/// its own time and the rest are held again.
#[test]
fn held_loops_pass_through_the_states_of_running_them() {
    let programs: Vec<_> = [300, 420, 260]
        .into_iter()
        .map(|rounds| (IRQS_MASKED, counting(rounds)))
        .collect();
    let entries: u64 = [300u64, 420, 260]
        .iter()
        .map(|rounds| PREFIX + (rounds + 1) * 20)
        .sum();
    let accounted = check(&programs, &[], entries + 64, 997);
    assert_held(&accounted, entries / 2);
}

/// An interrupt a held processor takes runs its handler at the same
/// instruction as without holds; one it masks leaves it held.
#[test]
fn an_interrupt_reaches_a_held_processor_at_its_instruction() {
    let line = [(2001, Drive::Pulse), (5003, Drive::Pulse)];
    for first in [IRQS_ON, IRQS_MASKED] {
        let programs = [
            (first, counting(400)),
            (IRQS_ON, counting(400)),
            (IRQS_MASKED, counting(400)),
        ];
        let accounted = check(&programs, &line, 3 * 401 * 20 + 200, 499);
        assert_held(&accounted, 3 * 400 * 20 / 2);
    }
}

/// A device writes an instruction of a held loop: its processor executes the
/// new instruction from its next turn on. The loop it makes no longer
/// proves, so no processor is held after the write.
#[test]
fn a_write_to_a_held_loops_code_takes_effect_at_its_tick() {
    // ADD r10, r10, r0 in the place of the second processor's ADD r10, r2, r0.
    let address = 0x2000 + 4 * (PREFIX + 5);
    let line = [(3001, Drive::Store(address, 0xe08a_a000))];
    let programs = [(IRQS_MASKED, counting(400)), (IRQS_MASKED, counting(400))];
    let accounted = check(&programs, &line, 2 * 401 * 20 + 200, 499);
    assert_held(&accounted, 4000);
}

/// A count down of register arithmetic alone, with no cache operation. Each
/// round's results follow from the counter and registers the loop leaves alone.
const PLAIN: [u32; 4] = [
    0xe187_2810, // orr r2, r7, r0, lsl r8
    0xe082_a000, // add r10, r2, r0
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fffb, // bge to the orr
];
/// A count down that sums into a register it also reads: a round's result
/// depends on the rounds before it, which the proof does not follow.
const SUMMING: [u32; 4] = [
    0xe08a_a000, // add r10, r10, r0
    0xe029_900a, // eor r9, r9, r10
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fffb, // bge to the add
];
/// The same count down with a load in every round.
const LOADING: [u32; 4] = [
    0xe08a_a000, // add r10, r10, r0
    0xe59f_9000, // ldr r9, [pc]
    0xe250_0001, // subs r0, r0, #1
    0xaaff_fffb, // bge to the add
];
const NOP: u32 = 0xe1a0_0000;

/// Count down from `rounds` around `body` after `pad` more instructions,
/// then wait for good.
fn counting_around(rounds: u32, pad: usize, body: &[u32]) -> Vec<u32> {
    let mut words = vec![0xe300_0000 | (rounds >> 12) << 16 | rounds & 0xfff]; // movw r0, #rounds
    words.extend(std::iter::repeat_n(NOP, pad));
    words.extend(body);
    words.extend([WFI, 0xeaff_fffd]); // and back to the WFI
    words
}

/// The proof is of the instructions, not of a place or a known routine: a
/// plain count down that does no cache maintenance is held wherever it lies
/// in its program, and passes through the states of running it.
#[test]
fn any_register_count_down_is_held_wherever_it_lies() {
    let shapes = [(2000u32, 0usize), (2600, 3), (1800, 7)];
    let programs: Vec<_> = shapes
        .iter()
        .map(|&(rounds, pad)| (IRQS_MASKED, counting_around(rounds, pad, &PLAIN)))
        .collect();
    let entries: u64 = shapes
        .iter()
        .map(|&(rounds, pad)| 1 + pad as u64 + (u64::from(rounds) + 1) * 4)
        .sum();
    let accounted = check(&programs, &[], entries + 64, 997);
    assert_held(&accounted, entries / 2);
}

/// Loops of the same shape that the proof does not cover are never held, and
/// run as they always did: one that reads memory in every round, and one
/// whose rounds depend on each other.
#[test]
fn a_count_down_the_proof_does_not_cover_is_never_held() {
    for body in [LOADING, SUMMING] {
        let programs: Vec<_> = [2000u32, 2600, 1800]
            .into_iter()
            .map(|rounds| (IRQS_MASKED, counting_around(rounds, 0, &body)))
            .collect();
        let accounted = check(&programs, &[], 3 * 2700 * 4, 997);
        for (engine, entries) in accounted {
            assert_eq!(entries, 0, "{engine} held a loop without a proof");
        }
    }
}
