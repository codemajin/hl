mod assets;
mod cli;
mod color;
mod config;
mod diag;
mod encoding;
mod escape;
mod highlight;
mod lines;
mod pager;
mod print;
mod stdout;
#[cfg(test)]
mod test_support;

use std::{
    env,
    ffi::OsString,
    fs::File,
    io::{self, BufWriter, IsTerminal, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use anyhow::{Result, anyhow, bail};
use assets::{CacheOutcome, DEFAULT_THEME, ThemeError};
use cli::{Args, Origin, PagingWhen, UserMapping};
use config::{Config, Dirs};
use diag::{Warning, describe_error, describe_io_error, escape_controls};
use highlight::{GiveUpReason, Highlighter, Limits, MappingPattern, Syntax, find_language};
use lines::{LineHighlight, LineState};
use pager::{Pager, PagerEnv, SpawnError};
use print::{
    HeaderWriter, Input, PrintOutcome, Printer, Problem, TrackedWriter, is_stdin, print_all,
};
use syntect::{highlighting::Theme, parsing::SyntaxSet};

fn main() -> ExitCode {
    let dirs = Dirs::from_env();
    let config = Config::load(&dirs, show_warning);
    let args = cli::parse_with(
        config.as_ref(),
        env::args_os(),
        |name| env::var_os(name),
        show_warning,
    )
    .unwrap_or_else(|e| e.exit());
    match run(&args, &dirs, &stdout::check()) {
        Ok(code) => code,
        // A closed pipe (`hl ... | head`) is a normal way to stop reading.
        Err(err) if err.downcast_ref::<io::Error>().is_some_and(is_broken_pipe) => {
            ExitCode::SUCCESS
        }
        Err(err) => {
            // The message can contain a path or a name from the user.
            diag::emit(escape_controls(&describe_error(&err)));
            ExitCode::FAILURE
        }
    }
}

/// Runs `hl`, with custom syntaxes, themes and the cache in `dirs`.
/// `stdout` tells whether stdout is open, and is checked only by the
/// commands that write to it.
fn run(args: &Args, dirs: &Dirs, stdout: &io::Result<()>) -> Result<ExitCode> {
    if let Some(code) = run_info_command(args, dirs, stdout)? {
        return Ok(code);
    }

    let stdout_is_tty = io::stdout().is_terminal();
    let colored = args.should_color(stdout_is_tty);
    let syntaxes = args
        .needs_syntaxes(colored)
        .then(|| Arc::new(assets::load_syntaxes(dirs, show_warning)));
    let printer = build_printer(args, colored, syntaxes, || load_theme(&args.theme, dirs))?;
    let lines = build_line_state(args, printer.highlighter.as_ref());
    let pager_env = read_pager_env(|name| env::var_os(name));
    print_inputs(
        args,
        &printer,
        lines,
        OutputMode {
            colored,
            stdout_is_tty,
        },
        &pager_env,
        stdout,
    )
}

/// Where and how the inputs are printed.
#[derive(Debug, Clone, Copy)]
struct OutputMode {
    /// Whether the output is colored.
    colored: bool,
    /// Whether stdout is a terminal.
    stdout_is_tty: bool,
}

/// Runs the command that prints something other than the inputs
/// (`--completions`, `--list-themes`, ...), if one is given. The parser
/// takes at most one of them.
fn run_info_command(args: &Args, dirs: &Dirs, stdout: &io::Result<()>) -> Result<Option<ExitCode>> {
    let code = if let Some(shell) = args.completions {
        print_command_output(stdout, |out| cli::print_completions(shell, out))?
    } else if args.man {
        print_command_output(stdout, |out| cli::print_man(out))?
    } else if args.build_cache {
        let outcome = assets::build_cache(dirs, show_warning)?;
        print_command_output(stdout, |out| print_cache_outcome(&outcome, out))?
    } else if args.clear_cache {
        assets::clear_cache(dirs)?;
        ExitCode::SUCCESS
    } else if args.list_themes {
        print_command_output(stdout, |out| list_themes(dirs, out))?
    } else if args.list_languages {
        print_command_output(stdout, |out| list_languages(dirs, out))?
    } else {
        return Ok(None);
    };
    Ok(Some(code))
}

/// The printer for `args`. `syntaxes` are those loaded when
/// `Args::needs_syntaxes` asks for them, and `theme` is called only when the
/// output is highlighted.
fn build_printer(
    args: &Args,
    colored: bool,
    syntaxes: Option<Arc<SyntaxSet>>,
    theme: impl FnOnce() -> Theme,
) -> Result<Printer> {
    let (forced_syntax, mappings) = match &syntaxes {
        Some(syntaxes) => {
            let forced_syntax = args
                .language
                .as_deref()
                .map(|lang| {
                    find_language(syntaxes, lang)
                        .ok_or_else(|| anyhow!("unknown language '{lang}' (see --list-languages)"))
                })
                .transpose()?;
            let mappings = resolve_mappings(syntaxes, args.mappings(), show_warning)?;
            (forced_syntax, mappings)
        }
        None => (None, Vec::new()),
    };
    let highlighter = syntaxes.filter(|_| colored).map(|syntaxes| {
        Highlighter::new(
            syntaxes,
            theme(),
            args.color_depth(color::detect_from_env),
            mappings,
        )
    });
    Ok(Printer {
        highlighter,
        forced_syntax,
        visibility: args.visibility(),
        limits: args.limits(),
        strip_escapes: args.should_strip_escapes(colored),
    })
}

/// Looks up the language of each syntax mapping, and pairs it with the
/// pattern for the highlighter. An unknown language is an error on the
/// command line, but only a warning in the config file, passed to `report`,
/// which never stops `hl` from printing.
fn resolve_mappings<'m>(
    syntaxes: &Arc<SyntaxSet>,
    mappings: impl IntoIterator<Item = &'m UserMapping>,
    mut report: impl FnMut(Warning),
) -> Result<Vec<(MappingPattern, Syntax)>> {
    let mut resolved = Vec::new();
    for mapping in mappings {
        let Some(syntax) = find_language(syntaxes, &mapping.language) else {
            let msg = format!(
                "unknown language '{}' in map-syntax '{}'",
                mapping.language, mapping.spec
            );
            match &mapping.origin {
                Origin::ConfigFile(path) => report(Warning::File {
                    path: path.clone(),
                    message: format!("{msg}, ignoring it"),
                }),
                Origin::CommandLine => bail!("{msg} (see --list-languages)"),
            }
            continue;
        };
        resolved.push((mapping.pattern.clone(), syntax));
    }
    Ok(resolved)
}

/// The theme called `name`, or the default theme with a warning.
fn load_theme(name: &str, dirs: &Dirs) -> Theme {
    let themes = load_themes(dirs);
    themes.load(name).unwrap_or_else(|reason| {
        warn_theme_fallback(name, &reason);
        themes.default_theme()
    })
}

fn warn_theme_fallback(name: &str, reason: &ThemeError) {
    match reason {
        ThemeError::Unknown => diag::emit(format_args!(
            "unknown theme '{}', falling back to {DEFAULT_THEME} (see --list-themes)",
            escape_controls(name)
        )),
        ThemeError::Broken { path, error } => {
            warn_bad_theme(path, error);
            diag::emit(format_args!("falling back to {DEFAULT_THEME}"));
        }
    }
}

/// Warns that the custom theme at `path` is skipped because of `error`.
fn warn_bad_theme(path: &Path, error: &str) {
    diag::warn(path, &format!("cannot load theme, skipping it: {error}"));
}

/// Shows a problem that another module found and went on after.
fn show_warning(warning: Warning) {
    match warning {
        Warning::File { path, message } => diag::warn(&path, &message),
        Warning::Note(message) => diag::emit(escape_controls(&message)),
    }
}

/// Shows a problem with an input that `print_all` went on after.
fn show_problem(path: &Path, problem: Problem) {
    match problem {
        Problem::Unreadable(e) => diag::warn(path, &describe_io_error(e)),
        Problem::CannotHighlight(reason @ GiveUpReason::Failed(_)) => diag::warn(
            path,
            &format!("cannot highlight: {reason}, printing the rest as plain text"),
        ),
        Problem::CannotHighlight(reason @ GiveUpReason::Stalled(_)) => diag::warn(
            path,
            &format!(
                "cannot highlight: {reason}, printing the rest and any later inputs as plain text"
            ),
        ),
    }
}

/// The line numbering, squeezing and range of `args`. `--highlight-line`
/// needs the theme's colors, so it applies only with a `highlighter`.
fn build_line_state(args: &Args, highlighter: Option<&Highlighter>) -> LineState {
    let lines = LineState::new(args.numbering(), args.squeeze_blank, args.line_range);
    match highlighter {
        Some(hl) if !args.highlight_line.is_empty() => lines.with_highlight(LineHighlight {
            ranges: args.highlight_line.clone(),
            sgr: hl.line_highlight_sgr(),
        }),
        _ => lines,
    }
}

/// Prints the inputs to the pager that `pager_env` chooses or to stdout, and
/// returns the exit code: failure when an input could not be read.
fn print_inputs(
    args: &Args,
    printer: &Printer,
    lines: LineState,
    OutputMode {
        colored,
        stdout_is_tty,
    }: OutputMode,
    pager_env: &PagerEnv,
    stdout: &io::Result<()>,
) -> Result<ExitCode> {
    check_write(stdout)?;
    let mut pager = start_pager(args.paging(), stdout_is_tty, pager_env)?;
    if colored && pager.is_none() {
        stdout::enable_vt();
    }
    let mut out = TrackedWriter::new(BufWriter::new(match pager.as_mut() {
        Some(p) => Box::new(p.stdin()) as Box<dyn Write>,
        None => Box::new(io::stdout().lock()),
    }));

    let inputs = if args.files.is_empty() {
        vec![PathBuf::from("-")]
    } else {
        args.files.clone()
    };
    let headers = args.header.then(|| HeaderWriter::new(colored));
    let limits = printer.limits;
    let open = |path| open_input(path, limits);
    let PrintOutcome {
        input_failed,
        write_error,
    } = print_all(
        &inputs,
        open,
        printer,
        &mut out,
        lines,
        headers,
        show_problem,
    );

    let flushed = match write_error {
        Some(e) => Err(e),
        None => out.flush(),
    };
    check_write(&flushed)?;
    drop(out);
    if let Some(p) = pager {
        p.finish()?;
    }
    Ok(if input_failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

/// `$PAGER` and `$LESS`, as `getenv` returns them. A `PAGER` that is not
/// valid Unicode counts as unset.
fn read_pager_env(getenv: impl Fn(&str) -> Option<OsString>) -> PagerEnv {
    PagerEnv {
        pager: getenv("PAGER").and_then(|v| v.into_string().ok()),
        // An empty `LESS` gives `less` no options, so it counts as unset.
        less_is_set: getenv("LESS").is_some_and(|v| !v.is_empty()),
    }
}

/// Starts the pager that `pager_env` chooses, when `when` asks for one and
/// `stdout_is_tty` tells that stdout is a terminal.
fn start_pager(
    when: PagingWhen,
    stdout_is_tty: bool,
    pager_env: &PagerEnv,
) -> Result<Option<Pager>> {
    if !when.should_page(stdout_is_tty) {
        return Ok(None);
    }
    pager_or_stdout(Pager::spawn(pager_env, when))
}

/// The pager that `spawned` started, or `None` with a warning when the
/// default pager is missing, as `less` usually is on Windows, so that the
/// output goes to stdout.
fn pager_or_stdout(spawned: Result<Pager, SpawnError>) -> Result<Option<Pager>> {
    match spawned {
        Ok(pager) => Ok(Some(pager)),
        Err(err @ SpawnError::DefaultMissing) => {
            diag::emit(err);
            Ok(None)
        }
        Err(err) => Err(err.into()),
    }
}

fn open_input(path: &Path, limits: Limits) -> io::Result<Input<'_>> {
    if is_stdin(path) {
        return Ok(Input {
            source: Box::new(io::stdin().lock()),
            path: None,
            too_large: false,
        });
    }
    let file = File::open(path).map_err(|e| directory_error(path, e))?;
    Ok(Input {
        too_large: limits.exceeds_size(file.metadata()?.len()),
        source: Box::new(file),
        path: Some(path),
    })
}

/// `err`, from opening `path`, as "Is a directory" on Windows when `path` is
/// one. On Unix a directory opens and fails to read with that message, but
/// on Windows opening it fails with "Access is denied".
fn directory_error(path: &Path, err: io::Error) -> io::Error {
    if cfg!(windows) && path.is_dir() {
        io::Error::new(io::ErrorKind::IsADirectory, "Is a directory")
    } else {
        err
    }
}

fn is_broken_pipe(err: &io::Error) -> bool {
    err.kind() == io::ErrorKind::BrokenPipe
}

/// Turns the result of writing the output into the error `hl` reports. A
/// closed pipe (`hl ... | head`) is a normal way to stop reading.
fn check_write(result: &io::Result<()>) -> Result<()> {
    match result {
        Err(e) if !is_broken_pipe(e) => bail!("write error: {}", describe_io_error(e)),
        _ => Ok(()),
    }
}

/// Writes the output of a command that exits without printing the inputs
/// (`--list-themes`, ...), with write errors handled like the normal output.
fn print_command_output(
    stdout: &io::Result<()>,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<ExitCode> {
    check_write(stdout)?;
    let mut out = io::stdout().lock();
    check_write(&write(&mut out).and_then(|()| out.flush()))?;
    Ok(ExitCode::SUCCESS)
}

fn print_cache_outcome(outcome: &CacheOutcome, out: &mut dyn Write) -> io::Result<()> {
    match outcome {
        CacheOutcome::Empty { dir } => {
            writeln!(
                out,
                "no custom syntaxes in {}, nothing to cache",
                dir.display()
            )
        }
        CacheOutcome::Cached { added, total, path } => {
            writeln!(
                out,
                "cached {added} of {total} custom syntaxes in {}",
                path.display()
            )
        }
    }
}

fn load_themes(dirs: &Dirs) -> assets::Themes {
    assets::Themes::scan(assets::theme_dir(dirs).as_deref(), show_warning)
}

fn list_themes(dirs: &Dirs, out: &mut dyn Write) -> io::Result<()> {
    let themes = load_themes(dirs);
    let (names, broken) = themes.usable_names();
    for (path, error) in &broken {
        warn_bad_theme(path, error);
    }
    for name in names {
        writeln!(out, "{name}")?;
    }
    Ok(())
}

fn list_languages(dirs: &Dirs, out: &mut dyn Write) -> io::Result<()> {
    let syntaxes = assets::load_syntaxes(dirs, show_warning);
    for (name, extensions) in highlight::languages(&syntaxes) {
        writeln!(out, "{name}: {}", extensions.join(", "))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{color::Depth, test_support::bundled_syntaxes};

    /// The `getenv` of an environment that holds only `vars`.
    fn getenv<'a>(vars: &'a [(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        |name| {
            vars.iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    /// `argv` with a fixed color depth, so that the terminal of the
    /// developer does not matter.
    fn args(argv: &[&str]) -> Args {
        let argv = ["hl", "--color-depth=256"].iter().chain(argv);
        cli::parse_with(None, argv, |_| None, |w| panic!("{w:?}")).unwrap()
    }

    fn printer(argv: &[&str], colored: bool) -> Result<Printer> {
        let parsed = args(argv);
        let syntaxes = parsed.needs_syntaxes(colored).then(bundled_syntaxes);
        build_printer(&parsed, colored, syntaxes, Theme::default)
    }

    fn highlighter() -> Highlighter {
        Highlighter::new(
            bundled_syntaxes(),
            Theme::default(),
            Depth::Ansi256,
            Vec::new(),
        )
    }

    #[test]
    fn rejects_an_unknown_language() {
        for colored in [true, false] {
            let err = printer(&["--language=nope"], colored).unwrap_err();
            assert_eq!(
                err.to_string(),
                "unknown language 'nope' (see --list-languages)"
            );
        }
    }

    #[test]
    fn rejects_an_unknown_language_in_a_mapping() {
        let err = printer(&["--map-syntax=*.foo:nope"], false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "unknown language 'nope' in map-syntax '*.foo:nope' (see --list-languages)"
        );
    }

    #[test]
    fn unknown_language_in_the_config_is_skipped() {
        let origin = Origin::ConfigFile(PathBuf::from("config.toml"));
        let unknown = UserMapping::parse("*.x:no-such-language", origin).unwrap();
        let known = UserMapping::parse("*.y:Rust", Origin::CommandLine).unwrap();
        let mut warnings = Vec::new();
        let resolved = resolve_mappings(&bundled_syntaxes(), [&unknown, &known], |w| {
            warnings.push(w);
        })
        .unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved[0].1.name, "Rust");
        assert_eq!(
            warnings,
            [Warning::File {
                path: PathBuf::from("config.toml"),
                message: "unknown language 'no-such-language' in map-syntax \
                          '*.x:no-such-language', ignoring it"
                    .to_string(),
            }]
        );
    }

    #[test]
    fn known_languages_in_mappings_warn_nothing() {
        let origin = Origin::ConfigFile(PathBuf::from("config.toml"));
        let mapping = UserMapping::parse("*.y:Rust", origin).unwrap();
        let mut warnings = Vec::new();
        let resolved =
            resolve_mappings(&bundled_syntaxes(), [&mapping], |w| warnings.push(w)).unwrap();
        assert_eq!(resolved.len(), 1);
        assert_eq!(warnings, []);
    }

    #[test]
    fn forces_the_language_even_without_color() {
        for colored in [true, false] {
            let printer = printer(&["--language=rust"], colored).unwrap();
            assert_eq!(printer.forced_syntax.unwrap().name, "Rust");
            assert_eq!(printer.highlighter.is_some(), colored);
        }
    }

    #[test]
    fn loads_no_theme_without_color() {
        let args = args(&[]);
        let printer = build_printer(&args, false, None, || -> Theme {
            panic!("the theme must not be loaded")
        })
        .unwrap();
        assert!(printer.highlighter.is_none());
        assert!(printer.forced_syntax.is_none());
        assert!(!printer.strip_escapes);
    }

    #[test]
    fn highlights_and_strips_escapes_with_color() {
        let printer = printer(&[], true).unwrap();
        assert!(printer.highlighter.is_some());
        assert!(printer.forced_syntax.is_none());
        assert!(printer.strip_escapes);

        let printer = self::printer(&["--strip-ansi=never"], true).unwrap();
        assert!(!printer.strip_escapes);
    }

    #[test]
    fn highlights_lines_only_with_a_highlighter() {
        let args = args(&["-H", "2"]);
        assert!(build_line_state(&args, None).is_passthrough());
        assert!(!build_line_state(&args, Some(&highlighter())).is_passthrough());
    }

    #[test]
    fn passes_lines_through_without_line_options() {
        let args = args(&[]);
        assert!(build_line_state(&args, None).is_passthrough());
        assert!(build_line_state(&args, Some(&highlighter())).is_passthrough());
    }

    #[test]
    fn numbers_lines_without_a_highlighter() {
        let args = args(&["-n"]);
        assert!(!build_line_state(&args, None).is_passthrough());
    }

    /// A `$PAGER` that is not installed.
    fn missing_pager_env() -> PagerEnv {
        PagerEnv {
            pager: Some("hl-no-such-pager".into()),
            less_is_set: false,
        }
    }

    #[test]
    fn starts_no_pager_unless_asked_and_on_a_terminal() {
        // A missing pager would fail if it were started.
        for (when, stdout_is_tty) in [
            (PagingWhen::Never, true),
            (PagingWhen::Always, false),
            (PagingWhen::Auto, false),
        ] {
            let pager = start_pager(when, stdout_is_tty, &missing_pager_env()).unwrap();
            assert!(pager.is_none(), "{when:?}, stdout_is_tty {stdout_is_tty}");
        }
    }

    #[test]
    fn a_missing_default_pager_falls_back_to_stdout() {
        assert!(
            pager_or_stdout(Err(SpawnError::DefaultMissing))
                .unwrap()
                .is_none()
        );
        let err = SpawnError::Start {
            program: "less".into(),
            err: io::ErrorKind::NotFound.into(),
        };
        assert!(pager_or_stdout(Err(err)).is_err());
    }

    /// The error goes up through `run`, and `main` turns every error into
    /// `hl: <message>` and exit status 1.
    #[test]
    fn reports_a_pager_that_fails_to_start() {
        for when in [PagingWhen::Always, PagingWhen::Auto] {
            let err = start_pager(when, true, &missing_pager_env()).unwrap_err();
            let msg = err.to_string();
            assert!(
                msg.starts_with("failed to start pager 'hl-no-such-pager': "),
                "{msg}"
            );
            assert!(!msg.contains("os error"), "{msg}");
        }
    }

    #[test]
    fn an_empty_less_counts_as_unset() {
        for (less, set) in [(None, false), (Some(""), false), (Some("-R"), true)] {
            let vars: Vec<_> = less.map(|v| ("LESS", v)).into_iter().collect();
            assert_eq!(
                read_pager_env(getenv(&vars)).less_is_set,
                set,
                "LESS={less:?}"
            );
        }
    }

    #[test]
    fn reads_the_pager_command_from_the_pager_var() {
        assert_eq!(read_pager_env(getenv(&[])).pager, None);
        let pager_env = read_pager_env(getenv(&[("PAGER", "less -S")]));
        assert_eq!(pager_env.pager.as_deref(), Some("less -S"));
    }

    #[test]
    fn a_closed_pipe_is_not_a_write_error() {
        check_write(&Ok(())).unwrap();
        check_write(&Err(io::ErrorKind::BrokenPipe.into())).unwrap();
        let err = check_write(&Err(io::ErrorKind::PermissionDenied.into())).unwrap_err();
        assert!(err.to_string().starts_with("write error: "), "{err}");
    }

    /// A pager that quits before reading everything, as `less` does when the
    /// user presses `q`, is a normal way to stop reading.
    #[cfg(unix)]
    #[test]
    fn a_pager_that_quits_early_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("big.txt");
        // Far more than a pipe holds, so that writing fails.
        std::fs::write(&input, "line\n".repeat(200_000)).unwrap();
        let input = input.to_str().unwrap();
        let printer = printer(&["--paging=always", input], false).unwrap();
        let args = args(&["--paging=always", input]);
        let lines = build_line_state(&args, None);
        let quits = PagerEnv {
            pager: Some("sh -c 'exit 0'".into()),
            less_is_set: false,
        };
        let mode = OutputMode {
            colored: false,
            stdout_is_tty: true,
        };
        let code = print_inputs(&args, &printer, lines, mode, &quits, &Ok(())).unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
    }
}
