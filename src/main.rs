mod host_key;
mod inventory;
mod manager;
mod runner;
mod session;
mod sudo;
mod terminal;

use inventory::discover;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::net::IpAddr;
use std::num::NonZeroUsize;
use std::process;

use clap::Parser;
use env_logger::Env;
use log::{debug, error, info};

// Define command-line arguments using the clap library
#[derive(Parser, Debug)]
#[command(author = "AB ab@hexor.ru", version, about = "Parallel SSH executor in Rust", long_about = None)]
struct Args {
    /// SSH user
    #[arg(short = 'u', short_alias = 'l', long, default_value_t = whoami::username())]
    username: String,

    /// Match names in known_hosts
    #[arg(short, long)]
    known_hosts: bool,

    /// Host expressions, or regular expressions with -k
    #[arg(short, long, num_args = 1..)]
    expression: Vec<String>,

    /// Remote command
    #[arg(short, long, default_value = "", hide_default_value = true)]
    command: String,

    /// Print one exit code per host
    #[arg(long)]
    code: bool,

    /// Skip the initial host confirmation
    #[arg(short = 'f', long)]
    noconfirm: bool,

    /// Maximum concurrent connections
    #[arg(short, long, default_value = "100")]
    parallel: NonZeroUsize,

    /// Open the interactive SSH manager
    #[arg(short = 'i', long, alias = "intercative", conflicts_with_all = ["tty", "code"])]
    interactive: bool,

    /// Forward remote sudo prompts in the console (default off)
    #[arg(long, conflicts_with = "tty")]
    ask_sudo: bool,

    /// Use the terminal directly, one host at a time
    #[arg(short = 't', long, conflicts_with = "code")]
    tty: bool,
}

/// Host representation for both known_hosts entries and expanded patterns
#[derive(Debug, Default, Clone)]
struct Host {
    /// Hostname or IP address as a string
    name: String,
    port: Option<u16>,
    /// Resolved IP address (if available)
    ip: Option<IpAddr>,
}

impl PartialEq for Host {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.port == other.port
    }
}
impl Eq for Host {}
impl Hash for Host {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.name.hash(state);
        self.port.hash(state);
    }
}

impl Host {
    fn label(&self, suffix: &Option<String>) -> String {
        let name = shorten_hostname(&self.name, suffix);
        match self.port {
            Some(port) if name.contains(':') => format!("[{name}]:{port}"),
            Some(port) => format!("{name}:{port}"),
            None => name,
        }
    }
}

/// Find common domain suffix across all hostnames to simplify output display
///
/// This function analyzes all hostnames to identify a common domain suffix
/// which can be shortened during display to improve readability.
///
/// # Arguments
/// * `hostnames` - A slice of strings containing all server hostnames
///
/// # Returns
/// * `Option<String>` - The common suffix if found, or None
fn find_common_suffix(hostnames: &[String]) -> Option<String> {
    if hostnames.is_empty() {
        return None;
    }

    // Don't truncate if only one host
    if hostnames.len() == 1 {
        return None;
    }

    let first = &hostnames[0];

    // Start with assumption that the entire first hostname is the common suffix
    let mut common = first.clone();

    // Iterate through remaining hostnames, reducing the common part
    for hostname in hostnames.iter().skip(1) {
        // Exit early if no common part remains
        if common.is_empty() {
            return None;
        }

        // Find common suffix with current hostname
        let mut new_common = String::new();

        // Search for common suffix by comparing characters from right to left
        let mut common_chars = common.chars().rev();
        let mut hostname_chars = hostname.chars().rev();

        loop {
            match (common_chars.next(), hostname_chars.next()) {
                (Some(c1), Some(c2)) if c1 == c2 => new_common.insert(0, c1),
                _ => break,
            }
        }

        common = new_common;
    }

    // Ensure the common part is a valid domain suffix (starts with a dot)
    if common.is_empty() || !common.starts_with('.') {
        return None;
    }

    // Return the identified common suffix
    Some(common)
}

/// Shorten hostname by removing the common suffix and replacing with an asterisk
///
/// # Arguments
/// * `hostname` - The original hostname
/// * `common_suffix` - Optional common suffix to remove
///
/// # Returns
/// * `String` - Shortened hostname or original if no common suffix
fn shorten_hostname(hostname: &str, common_suffix: &Option<String>) -> String {
    match common_suffix {
        Some(suffix) if hostname.ends_with(suffix) => {
            let short_name = hostname[..hostname.len() - suffix.len()].to_string();
            format!("{}{}", short_name, "*")
        }
        _ => hostname.to_string(),
    }
}

/// Main entry point for the application
fn main() {
    let mut argv = std::env::args().skip(1);
    if argv.next().as_deref() == Some("--rexec-known-hosts") {
        let ok = host_key::provide(&argv.collect::<Vec<_>>()).unwrap_or(false);
        process::exit(i32::from(!ok));
    }

    // Initialize logging with minimal formatting (no timestamp, no target)
    env_logger::Builder::from_env(Env::default().default_filter_or("info"))
        .format_timestamp(None)
        .format_target(false)
        .init();

    // Parse command-line arguments
    let args = Args::parse();

    if args.interactive {
        match manager::run(&args) {
            Ok(true) => return,
            Ok(false) => process::exit(1),
            Err(e) => {
                error!("{e}");
                process::exit(1);
            }
        }
    }
    if args.command.is_empty() || args.expression.is_empty() {
        error!("Use -e HOST -c COMMAND, or -i to open the manager");
        process::exit(2);
    }
    let (targets, missing) = discover(&args.expression, args.known_hosts).unwrap_or_else(|e| {
        error!("{e}");
        process::exit(1)
    });
    if !targets.is_empty() {
        info!("Matched hosts:");
    }
    for host in &targets {
        info!("{} [{}]", host.label(&None), host.ip.unwrap());
    }
    for name in missing {
        debug!("Skipping unresolved host {name}");
    }
    if targets.is_empty() {
        error!("No valid hosts to connect to");
        process::exit(1);
    }
    let names = targets.iter().map(|h| h.name.clone()).collect::<Vec<_>>();
    let common_suffix = find_common_suffix(&names);

    if !args.noconfirm {
        let noun = if targets.len() == 1 { "host" } else { "hosts" };
        let prompt = format!("Run on {} {noun}? [y/N]", targets.len());
        let approved = if terminal::attached() {
            terminal::choose(&prompt, "yn\n", || true).map(|key| key == 'y')
        } else {
            eprint!("{prompt} ");
            let _ = io::stderr().flush();
            let mut answer = String::new();
            io::stdin().read_line(&mut answer).and_then(|n| {
                if n == 0 {
                    Err(io::Error::other(
                        "Confirmation needs input. Use -f for batch runs.",
                    ))
                } else {
                    Ok(matches!(
                        answer.trim().to_ascii_lowercase().as_str(),
                        "y" | "yes"
                    ))
                }
            })
        };
        match approved {
            Ok(true) => {}
            Ok(false) => return,
            Err(e) => {
                error!("{e}");
                process::exit(1);
            }
        }
    }

    match runner::run(&targets, &common_suffix, &args) {
        Ok(true) => {}
        Ok(false) => process::exit(1),
        Err(e) => {
            error!("{e}");
            process::exit(1);
        }
    }
}
