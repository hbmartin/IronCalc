//! Synthetic display-history scaling benchmark; no timing assertions.
//! Run: cargo run --release -p ironcalc_base --example display_edit_benchmark
//! Pass -- --spills for spill size, sample, retained bytes, edit ns, and replay ns.
//! Pass -- --merge-replay for operation, spill size, merge count, sample, undo
//! ns, and redo ns. Add a sample number to run only that sample.
//! Pass -- --cse-replay for median paused replay time for single-cell arrays.
//! Pass -- --paste-history for median CSV paste undo and redo time by history size.
//! Pass -- --incoming-merge-history for median incoming merge time by history size.
#![allow(clippy::unwrap_used, clippy::print_stdout)]
use ironcalc_base::{expressions::types::Area, types::MergedCell, ClipboardData, Model, UserModel};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    sync::atomic::{AtomicUsize, Ordering},
    time::Instant,
};

struct CountingAllocator;
static HEAP_BYTES: AtomicUsize = AtomicUsize::new(0);

// Delegate allocations to System and count live bytes in this benchmark process.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            HEAP_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        HEAP_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
        unsafe { System.dealloc(ptr, layout) };
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        let ptr = unsafe { System.realloc(ptr, layout, size) };
        if !ptr.is_null() {
            HEAP_BYTES.fetch_sub(layout.size(), Ordering::Relaxed);
            HEAP_BYTES.fetch_add(size, Ordering::Relaxed);
        }
        ptr
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn spill_history() {
    for rows in [100, 1_000] {
        let formula = format!("=SEQUENCE({rows},100)");
        for sample in 1..=5 {
            let mut raw = Model::new_empty("spill benchmark", "en", "UTC", "en").unwrap();
            raw.set_user_input(0, 1, 1, formula.clone()).unwrap();
            raw.evaluate();
            let mut model = UserModel::from_model(raw);

            let before = HEAP_BYTES.load(Ordering::Relaxed);
            let start = Instant::now();
            model.set_user_input(0, 1, 1, &formula).unwrap();
            let edit = start.elapsed();
            let retained = HEAP_BYTES.load(Ordering::Relaxed) as i64 - before as i64;

            model.pause_evaluation();
            let start = Instant::now();
            for _ in 0..3 {
                model.undo().unwrap();
                model.redo().unwrap();
            }
            let replay = start.elapsed();
            assert_eq!(
                model.get_formatted_cell_value(0, rows, 100).unwrap(),
                (rows * 100).to_string()
            );
            println!(
                "{},{sample},{retained},{},{}",
                rows * 100,
                edit.as_nanos(),
                replay.as_nanos()
            );
        }
    }
}

fn merge_replay(samples: impl IntoIterator<Item = usize> + Clone) {
    for rows in [100, 1_000] {
        let formula = format!("=SEQUENCE({rows},100)");
        for merges in [0, 100, 1_000] {
            let mut raw = Model::new_empty("merge replay", "en", "UTC", "en").unwrap();
            raw.workbook.worksheets[0].merged_cells = (0..merges)
                .map(|row| MergedCell {
                    row: row + 1,
                    column: 102,
                    width: 2,
                    height: 1,
                })
                .collect();
            raw.set_user_input(0, 1, 1, formula.clone()).unwrap();
            raw.evaluate();
            let saved = raw.to_bytes();
            for (operation, clear) in [("rewrite", false), ("clear", true)] {
                for sample in samples.clone() {
                    let mut model = UserModel::from_bytes(&saved, "en").unwrap();
                    if clear {
                        model
                            .range_clear_contents(&Area {
                                sheet: 0,
                                row: 1,
                                column: 1,
                                width: 100,
                                height: rows,
                            })
                            .unwrap();
                    } else {
                        model.set_user_input(0, 1, 1, &formula).unwrap();
                    }
                    model.pause_evaluation();
                    let mut undo = 0;
                    let mut redo = 0;
                    for _ in 0..3 {
                        let start = Instant::now();
                        model.undo().unwrap();
                        undo += start.elapsed().as_nanos();
                        assert_eq!(
                            model.get_formatted_cell_value(0, rows, 100).unwrap(),
                            (rows * 100).to_string()
                        );
                        let start = Instant::now();
                        model.redo().unwrap();
                        redo += start.elapsed().as_nanos();
                        let expected = if clear {
                            String::new()
                        } else {
                            (rows * 100).to_string()
                        };
                        assert_eq!(
                            model.get_formatted_cell_value(0, rows, 100).unwrap(),
                            expected
                        );
                    }
                    println!(
                        "{operation},{},{merges},{sample},{},{}",
                        rows * 100,
                        undo / 3,
                        redo / 3
                    );
                }
            }
        }
    }
}

fn cse_replay() {
    for size in [1_000, 2_000, 4_000, 8_000] {
        let mut raw = Model::new_empty("CSE replay", "en", "UTC", "en").unwrap();
        for row in 1..=size {
            raw.set_user_array_formula(0, row, 1, 1, 1, "=1").unwrap();
        }
        raw.evaluate();
        let mut model = UserModel::from_model(raw);
        model.pause_evaluation();
        model
            .range_clear_contents(&Area {
                sheet: 0,
                row: 1,
                column: 1,
                width: 1,
                height: size,
            })
            .unwrap();
        model.undo().unwrap();
        model.redo().unwrap();
        let mut undo = Vec::new();
        let mut redo = Vec::new();
        for _ in 0..7 {
            let start = Instant::now();
            model.undo().unwrap();
            undo.push(start.elapsed().as_nanos());
            assert_eq!(model.get_cell_content(0, size, 1).unwrap(), "=1");
            let start = Instant::now();
            model.redo().unwrap();
            redo.push(start.elapsed().as_nanos());
            assert!(model.get_cell_content(0, size, 1).unwrap().is_empty());
        }
        undo.sort_unstable();
        redo.sort_unstable();
        println!("{size},{},{}", undo[3], redo[3]);
    }
}

fn populated(rows: i32) -> UserModel<'static> {
    let mut raw = Model::new_empty("display benchmark", "en", "UTC", "en").unwrap();
    for row in 1..=rows {
        raw.update_cell_with_number(0, row, 10, 1.0).unwrap();
    }
    let mut model = UserModel::from_model(raw);
    model.pause_evaluation();
    model
}

fn paste_history() {
    const SAMPLES: usize = 31;
    let area = Area {
        sheet: 0,
        row: 1,
        column: 1,
        width: 2,
        height: 1,
    };
    println!("older_edits,median_undo_ns,median_redo_ns");
    for older_edits in [0, 1_000, 10_000] {
        let mut raw = Model::new_empty("paste history", "en", "UTC", "en").unwrap();
        raw.set_user_input(0, 1, 1, "original".into()).unwrap();
        raw.update_cell_with_number(0, 1, 26, 0.0).unwrap();
        raw.merge_cells(&area).unwrap();
        let mut model = UserModel::from_model(raw);
        model.pause_evaluation();
        // End with the same workbook and vary only the retained history.
        for edit in 0..older_edits {
            model
                .set_user_input(0, 1, 26, if edit % 2 == 0 { "1" } else { "0" })
                .unwrap();
        }
        model.paste_csv_string(&area, "1\t2").unwrap();
        model.flush_send_queue();
        let mut undo = Vec::with_capacity(SAMPLES);
        let mut redo = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let start = Instant::now();
            model.undo().unwrap();
            undo.push(start.elapsed().as_nanos());
            assert_eq!(model.get_merged_cells(0).unwrap().len(), 1);
            model.flush_send_queue();
            let start = Instant::now();
            model.redo().unwrap();
            redo.push(start.elapsed().as_nanos());
            assert!(model.get_merged_cells(0).unwrap().is_empty());
            model.flush_send_queue();
        }
        undo.sort_unstable();
        redo.sort_unstable();
        println!("{older_edits},{},{}", undo[SAMPLES / 2], redo[SAMPLES / 2]);
    }
}

fn incoming_merge_history() {
    const SAMPLES: usize = 31;
    let area = Area {
        sheet: 0,
        row: 1,
        column: 1,
        width: 2,
        height: 1,
    };
    let mut sender = UserModel::new_empty("merge history", "en", "UTC", "en").unwrap();
    sender.pause_evaluation();
    sender.merge_cells(&area).unwrap();
    let merge = sender.flush_send_queue();
    sender.undo().unwrap();
    let unmerge = sender.flush_send_queue();

    println!("older_edits,median_merge_ns");
    for older_edits in [0, 1_000, 10_000] {
        let mut model = UserModel::new_empty("merge history", "en", "UTC", "en").unwrap();
        model.pause_evaluation();
        model.set_user_input(0, 1, 26, "0").unwrap();
        // End with the same workbook and vary only the retained history.
        for edit in 0..older_edits {
            model
                .set_user_input(0, 1, 26, if edit % 2 == 0 { "1" } else { "0" })
                .unwrap();
        }
        model.flush_send_queue();

        let mut times = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let start = Instant::now();
            model.apply_external_diffs(&merge).unwrap();
            times.push(start.elapsed().as_nanos());
            assert_eq!(model.get_merged_cells(0).unwrap().len(), 1);
            model.apply_external_diffs(&unmerge).unwrap();
            assert!(model.get_merged_cells(0).unwrap().is_empty());
        }
        times.sort_unstable();
        println!("{older_edits},{}", times[SAMPLES / 2]);
    }
}

fn main() {
    let mut merge_args = std::env::args().skip_while(|arg| arg != "--merge-replay");
    if merge_args.next().is_some() {
        if let Some(sample) = merge_args.next().and_then(|arg| arg.parse::<usize>().ok()) {
            merge_replay(sample..=sample);
        } else {
            merge_replay(1..=10);
        }
        return;
    }
    if std::env::args().any(|arg| arg == "--cse-replay") {
        cse_replay();
        return;
    }
    if std::env::args().any(|arg| arg == "--incoming-merge-history") {
        incoming_merge_history();
        return;
    }
    if std::env::args().any(|arg| arg == "--paste-history") {
        paste_history();
        return;
    }
    if std::env::args().any(|arg| arg == "--spills") {
        spill_history();
        return;
    }
    for rows in [1_000, 10_000, 50_000] {
        let mut model = populated(rows);
        let start = Instant::now();
        for index in 0..100 {
            model.set_user_input(0, 1, 2, &index.to_string()).unwrap();
        }
        println!(
            "100 paused edits; {rows} unrelated cells: {:?}",
            start.elapsed()
        );
        let start = Instant::now();
        for row in 1..=rows {
            model.set_user_input(0, row, 1, "1").unwrap();
        }
        println!("paused population; {rows} inputs: {:?}", start.elapsed());
    }
    for count in [100, 1_000, 5_000] {
        let mut model = populated(50_000);
        for row in 1..=count {
            model.set_user_input(0, row, 1, "1").unwrap();
        }
        model.set_selected_cell(1, 1).unwrap();
        model.set_selected_range(1, 1, count, 1).unwrap();
        let clipboard = serde_json::to_value(model.copy_to_clipboard().unwrap()).unwrap();
        let data: ClipboardData = serde_json::from_value(clipboard["data"].clone()).unwrap();
        let range = serde_json::from_value(clipboard["range"].clone()).unwrap();
        model.set_selected_cell(1, 3).unwrap();
        let start = Instant::now();
        model.paste_from_clipboard(0, range, &data, true).unwrap();
        println!(
            "paused cut; {count} cells, 50,000 unrelated cells: {:?}",
            start.elapsed()
        );
    }
}
