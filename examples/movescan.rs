//! Dev tool: the lines tree-diff shows as moved in commits of a repo.
//!
//! cargo run --release --example movescan -- <repo> <rev>...
//! Prints `T <rev> <ms>` then `M <side> <file> <line>` (1-based) per moved line.
use std::time::Instant;
use tree_diff::engine::{analyze, Options};
use tree_diff::source::load_commit;
use tree_diff::view::build_views;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repo = git2::Repository::open(&args[0]).unwrap();
    for rev in &args[1..] {
        let t = Instant::now();
        let input = load_commit(&repo, rev, &[]).unwrap();
        let a = analyze(input, &Options::default());
        let views = build_views(&a, &[]);
        println!("T {rev} {}", t.elapsed().as_millis());
        for v in &views {
            for b in &v.blocks {
                if b.k != "mov" {
                    continue;
                }
                if let (Some(o), Some(p)) = (b.o, &v.old_path) {
                    for l in o[0]..o[1] {
                        println!("M old {p} {}", l + 1);
                    }
                }
                if let (Some(n), Some(p)) = (b.n, &v.new_path) {
                    for l in n[0]..n[1] {
                        println!("M new {p} {}", l + 1);
                    }
                }
            }
        }
    }
}
