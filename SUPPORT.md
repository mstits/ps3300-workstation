# Getting help

No sound, or no connection? Start with
[Troubleshooting](docs/getting-started.md#troubleshooting). It is sorted by what you see on screen.

## Where to ask

- **A question:** use Discussions if the repository has that tab. Otherwise open a blank issue.
- **Something is broken:** open an issue with the **Problem** form.
- **Your synth behaves differently from the docs:** use the **Hardware finding** form.
- **A security problem:** follow [Security](SECURITY.md), not a public issue.

PS-3300 Workstation is a preview, measured on one instrument, and not made or endorsed by Korg. For a
fault in the synth itself, ask Korg or your dealer.

## What to include

- what `ps3300 --version` prints, and your macOS version or other system
- whether the synth is in single-channel or multi-channel mode
- your audio interface, if the problem involves sound
- what you did, what you expected and what happened
- the log lines from around that moment

## Find the log

| How you started it | Where the log is |
| :--- | :--- |
| The Mac app | `~/Library/Application Support/ps3300/logs/ps3300.log` |
| A terminal | In that terminal. Add `2> ps3300.log` to the command to save it to a file. |
| Another program, with `--mcp-stdio` | Wherever that program keeps the error output of what it starts |

In Finder, press **Shift-Command-G** and paste the folder path to get there.

**Read the log before you post it.** It can contain your user name and the names of your folders,
files and devices. Replace anything private, and post only the lines that matter.
