# rexec

Run a command on multiple hosts with OpenSSH.

```sh
rexec -e 'web-[1:20].{prod,dev}.example.com' -c 'uptime'
rexec -k -e '^db-.*\.example\.com$' -c 'df -h'
rexec -i
```

Expressions support inclusive ranges and comma-separated lists. With `-k`, expressions match entries in `~/.ssh/known_hosts` as regular expressions. Set `RUST_LOG=debug` to see skipped names in the console.

The console prints each completed batch in host order. Each host gets a colored block with its output, marked stderr lines and exit code. `NO_COLOR=1` keeps the plain borders. Use `--code` for one exit code per host.

## Interactive manager

Open `rexec -i` to fill in hosts, command, SSH user and parallel limit. Press F5 to run. This example starts a prepared run immediately.

```sh
rexec -i -f -e 'web-[1:10].prod' -c 'uptime && sudo id -u'
```

Edit the command, host expression, SSH user and parallel limit in the top panel. Select a field with the arrows or a click, then press Enter to edit. Enter applies the value, Esc undoes the current edit, and Tab applies it and selects the next control.

**Run N tasks** starts the resolved hosts shown in the table. Starting from a field also applies the edit and waits for any pending lookup. During a run the button becomes **Stop N tasks**. Its count includes queued hosts, connections and pending input, and falls as tasks finish.

The host table highlights the selected row. The left column shows the endpoint, status and elapsed time from queue to completion. A rerun resets the timer. The right column follows up to five output lines per host.

| Key | Action |
| --- | --- |
| Tab | Switch between the top panel and the host table |
| Arrows, Enter | Select a top control and activate it or edit its value |
| F5 | Run all hosts or stop active tasks |
| F3 | Toggle **Sudo prompts** for the next run |
| ↑ / ↓ or j / k | Select a host |
| Enter | Answer the selected host's pending request or open its log |
| Click a waiting host | Answer that host directly |
| l | Open the selected host's log, including while it waits for input |
| PgUp / PgDn, ← / → | Scroll hosts or logs, or pan a log |
| End, Esc | Follow the log again, or return to the table |
| i | Review SSH keys, answer sudo, or send a line |
| e | Focus the host expression |
| Enter or Ctrl-S, Esc | Apply or undo the current field edit |
| + or F2 | Open the known_hosts picker. F2 also works while editing a field |
| - | Remove the selected host from the run list |
| r / R | Rerun one host or all hosts |
| x, q | Stop the selected session, or quit |
| ? | Show keys |

**Expression.** After a short pause in typing, rexec resolves the new names in the background. With Expression selected, the preview beneath it lists the generated names. The preview and host table update together when the latest result is ready. An incomplete expression keeps the previous list in view. A green check marks a resolved name and a red cross marks a failed lookup. PgUp and PgDn scroll the preview. The table combines resolved expression results with resolved picks from known_hosts. An endpoint present in both sources appears once. In-flight sessions keep their launch settings and remain accessible until they finish.

**Known hosts.** Open the picker with `+`, or start there with `rexec -i -k`. Type a name or port in the search field. Press ↓ for the first match and ↑ from the first row to resume typing. `/` returns to search from any row. `v` or Space toggles one peer. `Shift+V` starts a block, arrows or j/k extend it, and `Shift+V` marks it. Enter applies the selection, including an active block. Marks survive changes to the filter. Hashed entries are counted and skipped. If the file is missing or unreadable, expressions still work. With `-i -k -e REGEX`, matching names start as picks.

The manager stays open after completion. A rerun starts a fresh log for that host. Stopping a session signals its remote command group. Programs that detach from the SSH session can outlive it.

## Options

| Option | Action |
| --- | --- |
| `-e, --expression` | Select hosts |
| `-c, --command` | Run this command |
| `-k, --known-hosts` | Search known hosts |
| `-u, --username` | Set the SSH user |
| `-p, --parallel` | Limit concurrent connections (default 100) |
| `-f, --noconfirm` | Skip the initial host list confirmation |
| `-i, --interactive` | Open the terminal manager |
| `--code` | Print one exit code per host |
| `--ask-sudo` | Enable sudo prompts in the console (default off) |
| `-t, --tty` | Use the terminal directly, one host at a time |

## SSH host keys

One-time approvals require an OpenSSH client with `KnownHostsCommand`. In a terminal, rexec checks the selected hosts before running the command. Each host has a 10-second deadline for key and certificate discovery. New and changed keys appear with their SHA-256 fingerprints. In the manager, click a waiting host or press Enter on it to review its key. Press `y` to trust it for this run or Enter to skip it. Use `i` to review the queue, ↑ / ↓ to inspect fingerprints and `a` to trust the listed keys. OpenSSH checks the live connection again. A rerun asks again. Revoked keys and invalid certificates fail.

Batch runs use strict OpenSSH verification. A skipped host, connection error, or failed command gives rexec a nonzero exit code.

## Remote sudo

```sh
rexec --ask-sudo -e 'web-[1:10].prod' -c 'uptime && sudo id -u'
```

The **Sudo prompts** checkbox starts enabled in the manager. In the console, `--ask-sudo` enables the same forwarding. Both support ordinary sudo, including sudo inside a script. Forwarding uses a POSIX shell and standard Unix tools on the remote host. An isolated SSH channel handles sudo's askpass requests. The helper uses a private executable directory under the remote temporary directory or the SSH user's home and cleans up at exit.

At `? INPUT`, click the host or press Enter on its card to answer that host. For simultaneous sudo password requests, press `i` to open the queue. Use Enter to answer one by one or `a` to send one password to the listed recipients. Password entry is hidden. Retries and other challenges are handled individually. Esc skips the current prompt. Each new group needs a fresh answer.

Command output continues during input. In the manager, `i` also sends a line to the selected command's stdin and Ctrl-D closes it. Programs that open `/dev/tty` directly, or sites that require a TTY for sudo, can use `--tty` for a native terminal, one host at a time.

## Dependency updates

Install the Cargo plugin with `cargo install cargo-outdated --locked`. Run `cargo outdated` for the full dependency tree or `cargo outdated -R` for direct dependencies.

[![Release builds](https://github.com/house-of-vanity/rexec/actions/workflows/release.yml/badge.svg)](https://github.com/house-of-vanity/rexec/actions/workflows/release.yml)
