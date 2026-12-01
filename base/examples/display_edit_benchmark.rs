//! Synthetic display-history scaling benchmark; no timing assertions.
//! Run: cargo run --release -p ironcalc_base --example display_edit_benchmark
//! Pass -- --spills for spill size, sample, retained bytes, edit ns, and replay ns.
#![allow(clippy::unwrap_used, clippy::print_stdout)]
use ironcalc_base::{ClipboardData, Model, UserModel};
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

fn populated(rows: i32) -> UserModel<'static> {
    let mut raw = Model::new_empty("display benchmark", "en", "UTC", "en").unwrap();
    for row in 1..=rows {
        raw.update_cell_with_number(0, row, 10, 1.0).unwrap();
    }
    let mut model = UserModel::from_model(raw);
    model.pause_evaluation();
    model
}
fn main() {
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
