# ADR 0052: The dashboard shows and changes every setting, and reads the catalog

Status: accepted (2026-12-10); amended by
[ADR 0059](0059-dashboard-is-cheap-live-clickable-and-narrow-safe.md), which adds the mouse that
"Not done on purpose" below leaves out. Builds on [ADR 0051](0051-terminal-dashboard.md), which opened the
dashboard with four tabs and wrote only the allow list and a site's `method` and `browser`. It
changes one decision of 0051: the crate now depends on `ssoxy-webtools` (see "The catalog").

## Context

The owner asked for a dashboard that can configure everything ssoxy has, track what is in use and
audit it. After 0051 a person still edited the config file for every key but two, could not see
which of the file, a site, the top level or an environment variable decided a value, could not see
whether the native messaging host was registered, and could not browse the catalog or the actions
`ssoxy web` has.

## Decision

Four tabs and a chart, each with the rule of 0051: it reads files and the log, it writes only
through the code of a command, each change is a `tui` line in the log, and nothing it shows or
writes holds a cookie, a site's `env` or the arguments of its `command`.

### Settings: the schema is the list of keys

`fields.rs` reads `schema/config.schema.json`, which `ssoxy-core` already keeps equal to the config
structs (`SSOXY_WRITE_SCHEMA`), embedded with `include_str!`. It yields 12 rows for the top of the
file (the file's 10 keys, with `web` and `hook` replaced by their keys, minus `$schema` and
`sites`) and 21 for a site (its 17 keys, with `capture` replaced by its 5): enum fields become a
walk through their values, booleans a walk through `true`, `false` and not set, strings and numbers
a prompt, lists and maps read-only. Nothing in the dashboard names a key except the two it never
shows (`env`, `command`) and the three that an environment variable overrides (below). A test reads
every row of the schema, so a key added to `Config` is a row without a change here.

What is in effect comes from the code the commands use, not a copy of it:
[`Method::of`](../../crates/core/src/settings.rs) for a site's method,
`Config::web_method` and `web_browser` for `ssoxy web`, and `Config::settings(Some(site))` against
`settings(None)` to tell a site's own value from the top level's for `browser`, `ask`, `notify` and
`quiet`. An environment variable beats the file, a site's included: `settings::expand` puts a
setting on the command line only "when they don't give the flag, or set its environment variable",
and clap reads the variable for the flag. The table of variables (`ask`, `notify`, `quiet`) is
the one hand-kept list in the tab, and a test checks that each key's description in the schema
names its variable. The config has no log settings: the log's size is a constant of `ssoxy-core`.

A change is `edit::set_field`: `settings::update` with the key set or removed at its path (the
object above it is created, and removed when it ends up empty), checked on a copy by `Config::read`
and by the same combination checks as 0051 for every site, then written. A refusal leaves the file
byte for byte as it was, which a test shows for a `profile` on a site whose method is changed to
one that ignores it. The log line is `tui set <key>` or `tui site set <key>`: the key, never the
value, because a value may be an address with a password. For the same reason the prompt for a text
key starts empty, the current value is shown through `log::redact_urls`, and a prompt closed with
nothing typed changes nothing (`d` unsets). The first version of the `d` key took a site's `env` out
of the file in a test: a key that cannot be shown must also be refused a delete, and `d` on a list,
a map or a hidden key says so instead.

#### Checked as the commands check, written once, shown as the file has it

The first version of the check was a list of three combinations of its own, and it missed what
`settings::expand` also refuses: the extension with Vivaldi, capture with a Firefox a site gets from
the top level, and the same for `web`'s keys. The write now calls `settings::check`, which runs
`expand` for the site (or for every site) with each subcommand that takes a site's name, plus the
browser rule for `ssoxy web`, with the commands' own parser handed to the crate (`Env::cli`, from
`main`). Because `check` and `expand` share `Method::refused_browsers`, there is one list. A file
that already breaks a rule blocks a change at the top (it is checked as a whole), and says which
site and line. `Config::raw()` gives the file as written, so a `false` (which the structs leave out
when written back) shows as `false`, and the list of a switch can take it out.

A key's values are listed, and the one under the cursor is written on Enter (`Pick`), for choices,
switches and the Sites tab's `m` and `b`: walking a key with Enter had written each value on the
way, so a shim that started in between could read `ask: always` on its way to `never`. The
environment variable of a key is read from the commands' parser (the flag of `run` with that name),
not a list, and an empty variable counts as set, as `expand` has it (`settings::env_value`). The
source of `web.method` and `web.browser` is `Config::web_method_from` and `web_browser_from`, the
functions that pick the value.

### Extension

`ssoxy-extension` gains `browsers()`, which returns for each browser whether it is installed, which
host manifests exist (the user's and the machine's), the program each starts and whether that
program is there, which other browsers read the same manifest file, and how the browser has the
extension (a store or `setup`'s unpacked folder). It is what `setup`'s check already gathers
(`registered()`, `sharing`, `reads_chromes`), exposed without asking any process; the connection and
version still come from the host's `status` answer, as in 0051. The Brave-on-macOS case, where its
host is read from Chrome's folder, shows as "also read by Brave" and the reason.

`i` and `u` run `ssoxy setup --browser` and `ssoxy uninstall --browser` in the hidden child of
the Health tab (`child.rs`, shared now: 30 s limit, no window, `SSOXY_NO_OPEN=1`), after a `y`. The
question is a box that wraps at any width and says what is written outside ssoxy's folders and
which other browsers read the same manifest. `Job::stop` kills the child from the thread that calls
it, which the quit path does, not at the next turn of a poll; tests with the test binary as the
child show a timeout, a stop and a stop before the start. The Health report runs again afterwards.
A catalog entry's `a` asks the same way, since the host is in a file that may not be yours. They write files and, on Windows, the registry, which is why they are keys with a
question and not part of a walk. What the extension has been allowed per site (the "Requested by
ssoxy" list of the extension itself) is kept in the extension and nothing hands it to the binary; no
channel was added. The tab shows ssoxy's `allow` list and the hosts turned away lately.

### The catalog

The Catalog and Actions tabs read the same entries `ssoxy web catalog list` does:
`Sites::load(catalog folder)`, built in and the user's files. `catalog list --json` was the
alternative (a hidden child, no new dependency), and it was tried: it gives an id, a name and a
kind, none of the host, the session hosts, the file, whether a file replaces a built-in entry, or
any action, which the tabs need. `ssoxy web actions list --json` loads no page without an entry,
but it overflowed the stack of a debug build on Windows when tried (a separate bug), and its data is
the recipes' `title`, `effect` and `params`, which are in the entries anyway. So `ssoxy-tui` now
depends on `ssoxy-webtools`: `cargo tree -p ssoxy-tui` goes from 207 to 326 crates, `Cargo.lock`
does not change (621 packages, the binary already has them), and `cargo test -p ssoxy-tui` now
builds webtools. 0051 kept the crate away from it to avoid that; the tabs are worth it. The entries
are read again only when a file of the catalog folder changes (name, size, time).

`a` allows an entry's host with `allow add`; a catalog file is never edited. Actions are listed and
not run: an action clicks on a real site and has its own confirmation (ADR 0019), so the tab shows
the command to copy (`ssoxy web actions run <entry> <action> --param NAME=…`), never a value for a
param, and no key of the tab does anything but move and filter, which a test presses through.

### Uses per minute

A line of bars on Services: the lines of the log that say something was used (the kinds of the
"used lately" lists), in each of the last 60 minutes, scaled to the busiest one; `▁` is none. It is
text, so `NO_COLOR` keeps it. Enter on a site already opens its lines in the Log tab (0051).

### Keys

The help and the docs page list the same keys from one table (`keys.rs`): the help shows those of
every tab and of the tab that is open, and the tables of `dashboard.md` are generated from it
(`SSOXY_WRITE_DASHBOARD_DOC=1 cargo test -p ssoxy-tui keys`); a test fails when they differ, and
another when a footer key is not described. With eight tabs the bar shows only the open tab's name
when the full bar does not fit.

Not done on purpose: the mouse. Capturing it stops the terminal's own selection, which is how a
host or the command of an action is copied, and the Actions tab depends on it.

## Evidence

- The schema has 10 keys at the top and 17 in a site (`schema/config.schema.json`); the tab shows 12
  and 21 rows (`fields::tests::the_fields_are_those_of_the_schema`,
  `settings::tests::every_field_of_the_schema_is_a_row_at_the_top_and_in_each_site`).
- `edit.rs` and `settings.rs` tests: a walk of a choice and `d` leave the file as it was, comments
  kept; a nested key is created and removed with its object; a refused value leaves the bytes
  as they were; a change that changes nothing is not logged; the log line names the key and holds
  no value; a site's `env` is never drawn, never changed.
- Every tab is drawn at 40x10, 60x12, 80x24, 120x40 and 200x60 from a sample config and log, with
  `NO_COLOR` too, and a site's address with a password and a token never reaches the screen.
- Not run: the dashboard in a terminal, `ssoxy setup --browser` and `uninstall` from the tab (the
  tests have no `ssoxy` to start), and the extension tab against a connected browser. They were
  read, not tried.

## Consequences

- A key of `Config` is a Settings row with no change to the dashboard; one that needs a hidden or
  read-only treatment is added to `fields::HIDDEN`, and one an environment variable overrides to
  `settings::ENV`.
- `ssoxy-extension` has one more public function, additive.
- The dashboard runs two commands that write outside ssoxy's folders (`setup` and `uninstall`),
  after a confirmation, and says so on the question.
- `cargo test -p ssoxy-tui` builds webtools.
