use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use tree_diff::engine::{analyze, fill_sources, fill_windows, Analysis, Options};
use tree_diff::model::Report;
use tree_diff::render_term::TermOpts;
use tree_diff::view::{build_views, FileView};
use tree_diff::{history, render_html, render_term, source};

#[derive(Parser)]
#[command(
    name = "tree-diff",
    version,
    about = "Semantic, move-aware diffs for git repositories (tree-sitter based)",
    args_conflicts_with_subcommands = true,
    after_help = "Examples:\n  tree-diff                      HEAD vs working tree\n  tree-diff --staged             HEAD vs index\n  tree-diff main..feature        two revisions\n  tree-diff show HEAD~2          one commit vs its parent\n  tree-diff files old/ new/      two files or directories, no git needed\n  tree-diff log src/lib.rs parse follow one function through history\n  tree-diff annotate main..HEAD  store summaries as git notes\n  tree-diff --html report.html   interactive move map + side-by-side view"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    #[command(flatten)]
    diff: DiffArgs,
}

#[derive(Subcommand)]
enum Cmd {
    /// Compare revisions / index / working tree (the default command)
    Diff(DiffArgs),
    /// Show the semantic changes introduced by one commit
    Show {
        #[arg(default_value = "HEAD")]
        commit: String,
        #[command(flatten)]
        out: OutArgs,
        /// Limit to these paths
        #[arg(last = true)]
        paths: Vec<String>,
    },
    /// Compare two files or two directories (no git required)
    Files {
        old: PathBuf,
        new: PathBuf,
        #[command(flatten)]
        out: OutArgs,
    },
    /// Follow one entity back through history, across renames and moves
    Log {
        /// File containing the entity at --rev
        file: String,
        /// Entity name or qualified name (e.g. `parse`, `Parser::parse`)
        entity: String,
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Stop after this many events
        #[arg(short = 'n', long, default_value_t = 50)]
        max: usize,
        /// Show the code diff of every event
        #[arg(short, long)]
        patch: bool,
        #[command(flatten)]
        out: OutArgs,
    },
    /// Write a semantic summary of each commit as a git note
    Annotate {
        /// A commit or a range like `main..HEAD`
        range: String,
        #[arg(long = "ref", default_value = "refs/notes/semantic")]
        notes_ref: String,
        /// Print the notes instead of writing them
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        tune: TuneArgs,
    },
}

#[derive(Args, Default)]
struct DiffArgs {
    /// Revisions: none (HEAD vs working tree), `REV`, `A..B`, `A...B`, or `A B`
    #[arg(num_args = 0..=2)]
    revs: Vec<String>,
    /// Compare HEAD (or REV) against the index instead of the working tree
    #[arg(long, alias = "cached")]
    staged: bool,
    /// Compare the index against the working tree (what plain `git diff` shows)
    #[arg(long, conflicts_with = "staged")]
    unstaged: bool,
    /// Read the working-tree content of this repo-relative path from stdin
    /// (for unsaved editor buffers)
    #[arg(long, value_name = "PATH")]
    stdin_path: Option<String>,
    #[command(flatten)]
    out: OutArgs,
    /// Limit to these paths (pathspecs)
    #[arg(last = true)]
    paths: Vec<String>,
}

#[derive(Clone, Copy, ValueEnum, Default)]
enum ColorWhen {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Args, Default)]
struct TuneArgs {
    /// Minimum size (in tokens) of a moved code block
    #[arg(long, default_value_t = 12)]
    min_fragment: usize,
    /// Similarity (0-1) required to pair entities with different names
    #[arg(long, default_value_t = 0.65)]
    fuzzy: f64,
    /// Total lines of code embedded in --html/--json output
    #[arg(long, default_value_t = 50_000)]
    max_report_lines: usize,
    /// Megabytes of full source embedded in --html for the side-by-side explorer
    #[arg(long, default_value_t = 16)]
    max_source_mb: usize,
}

#[derive(Args, Default)]
struct OutArgs {
    /// Write an interactive HTML report to this file
    #[arg(long, value_name = "FILE")]
    html: Option<PathBuf>,
    /// Open the HTML report in a browser after writing it
    #[arg(long, requires = "html")]
    open: bool,
    /// Print the full report as JSON
    #[arg(long)]
    json: bool,
    /// Print JSON with aligned side-by-side views of the changed files
    /// (for editor integrations)
    #[arg(long)]
    views: bool,
    /// With --views: only build views for these paths (either side)
    #[arg(long = "view-file", value_name = "PATH", requires = "views")]
    view_files: Vec<String>,
    /// Only print the summary, no code
    #[arg(short, long)]
    summary: bool,
    /// Lines of context around changes
    #[arg(short = 'U', long, default_value_t = 2)]
    context: usize,
    /// Max lines printed for added/deleted bodies
    #[arg(long, default_value_t = 12)]
    max_lines: usize,
    #[arg(long, value_enum, default_value_t = ColorWhen::Auto)]
    color: ColorWhen,
    #[command(flatten)]
    tune: TuneArgs,
}

impl TuneArgs {
    fn options(&self) -> Options {
        Options {
            min_fragment: self.min_fragment.max(3),
            fuzzy: self.fuzzy,
            max_report_lines: self.max_report_lines,
            ..Options::default()
        }
    }
}

impl OutArgs {
    fn term(&self) -> TermOpts {
        let color = match self.color {
            ColorWhen::Always => true,
            ColorWhen::Never => false,
            ColorWhen::Auto => std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
        };
        TermOpts { color, code: !self.summary, context: self.context, max_lines: self.max_lines }
    }
}

#[derive(Serialize)]
struct ViewsOutput<'a> {
    #[serde(flatten)]
    report: &'a Report,
    views: Vec<FileView>,
}

fn emit(mut a: Analysis, out: &OutArgs) -> Result<()> {
    if out.views {
        let views = build_views(&a, &out.view_files);
        serde_json::to_writer(std::io::stdout().lock(), &ViewsOutput { report: &a.report, views })?;
        println!();
        return Ok(());
    }
    if out.json || out.html.is_some() {
        fill_windows(&mut a, &out.tune.options());
    }
    if out.html.is_some() {
        fill_sources(&mut a, out.tune.max_source_mb << 20);
    }
    let a = &a;
    if out.json {
        println!("{}", serde_json::to_string_pretty(&a.report)?);
        return Ok(());
    }
    if let Some(path) = &out.html {
        render_html::write(&a.report, path)?;
        eprintln!("wrote {}", path.display());
        if out.open {
            let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
            let _ = std::process::Command::new(opener).arg(path).spawn();
        }
        let t = TermOpts { code: false, ..out.term() };
        print!("{}", render_term::render(a, &t));
        return Ok(());
    }
    print!("{}", render_term::render(a, &out.term()));
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    match cli.cmd {
        None => run_diff(cli.diff),
        Some(Cmd::Diff(d)) => run_diff(d),
        Some(Cmd::Show { commit, out, paths }) => {
            let repo = source::open_repo()?;
            let input = source::load_commit(&repo, &commit, &paths)?;
            emit(analyze(input, &out.tune.options()), &out)
        }
        Some(Cmd::Files { old, new, out }) => {
            let input = source::load_paths(&old, &new)?;
            emit(analyze(input, &out.tune.options()), &out)
        }
        Some(Cmd::Log { file, entity, rev, max, patch, out }) => {
            let repo = source::open_repo()?;
            let text = history::entity_log(&repo, &rev, &file, &entity, max, &out.tune.options(), &out.term(), patch)?;
            print!("{text}");
            Ok(())
        }
        Some(Cmd::Annotate { range, notes_ref, dry_run, tune }) => {
            let repo = source::open_repo()?;
            history::annotate(&repo, &range, &notes_ref, dry_run, &tune.options())
        }
    }
}

fn run_diff(d: DiffArgs) -> Result<()> {
    if d.revs.len() > 2 {
        bail!("at most two revisions");
    }
    let repo = source::open_repo()?;
    let mut overrides = Vec::new();
    if let Some(p) = d.stdin_path {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf).context("reading --stdin-path content")?;
        overrides.push((p, buf));
    }
    let spec = source::RevSpec {
        old: d.revs.first().cloned(),
        new: d.revs.get(1).cloned(),
        staged: d.staged,
        unstaged: d.unstaged,
        overrides,
    };
    let input = source::load_revs(&repo, &spec, &d.paths)?;
    emit(analyze(input, &d.out.tune.options()), &d.out)
}
