# ADR 0016: The command's output names the site

Status: accepted (2026-12-03). Amended by ADR 0018 (2026-12-04): the per-run CA it set aside now carries `{proxy}` over HTTPS, opt-in through `{ca}`.

## Context

`run` gives the command a local address for the site: `{url}`, `http://127.0.0.1:<port>`, or with
`{proxy}` the name `http://ssoxy.invalid` (ADR 0013). Every link the command builds from that base
points at a proxy that exists only for this run. Measured against a stand-in site on Windows 11
with the release build of 77ed920:

- The TeamCity CLI 1.9.1 prints `Logged in to http://127.0.0.1:53274` for `auth status`, and builds
  the links of `--web`, job steps and VCS roots the same way.
- mcp-jenkins 3.6.0 logs `Creating Jenkins client with url: http://127.0.0.1:53280`, and its
  `get_build_artifact_url` tool hands the agent `http://127.0.0.1:53280/job/demo/1/artifact/…`.
  The agent passes that link on to the user, who gets a dead page.
- `curl -w '%{url_effective}'` prints the local URL.

What the site itself returns names the site already: the proxy sends the site's own `Host`, so a
`webUrl` that TeamCity or Jenkins builds from the request is the site's. Only links the command
builds from its own base are local. The proxy sends each request's path and query to the site's
origin unchanged, so a local URL becomes the site's by its origin alone. A site under a path
(`https://example.org/grafana`) is `{url}/grafana`, and the prefix is in the path already.

The `mcp` bridge gets no rewrite. It talks to the remote MCP server with the site's `Host`, so the
server's answers name the site. The one local address it hands the host is on purpose: ssoxy's
sign-in page, `http://127.0.0.1:<port>/.ssoxy/sign-in?id=<secret>` (ADR 0014). Rewritten, that
would be a dead link on the site, and would send the page's secret id there.

## Decision

ssoxy rewrites the command's stdout and stderr as they go by, for `run` and every shim. When what
comes in on a pipe starts as an MCP host starts, ssoxy also maps the site's URLs in what the host
sends back to their local form. `--no-rewrite` turns both off.

### What changes

| The command prints | The user sees |
|--------------------|---------------|
| `http://127.0.0.1:<port>` | `https://app.example.org` |
| `http:\/\/127.0.0.1:<port>` (JSON) | `https:\/\/app.example.org` |
| `http%3A%2F%2F127.0.0.1%3A<port>`, either hex case (a `?redirect=` value) | `https%3A%2F%2Fapp.example.org` |
| `http%3A//127.0.0.1%3A<port>`, either hex case (Python's `urllib.parse.quote`) | `https%3A//app.example.org` |
| `http://ssoxy.invalid`, in the same four forms | the same |

A site on another port keeps it (`https://app.example.org:8443`). A match ends where the URL's host
and port end. A digit after the port is another port. A letter, digit, `-` or `_` after
`ssoxy.invalid` is another host. After either, `.` or `:` (`%3A` in the encoded forms) followed by a
letter or digit is another host or an explicit port. Those stay as printed. Nothing else changes:

- `{proxy}`'s own value, `http://ssoxy:<token>@127.0.0.1:<port>`, has its credentials before the
  host, so it matches no form and stays as it is. ssoxy never puts the token into a URL that names
  the site, where a user might paste it.
- An address without a scheme, such as curl's `Trying 127.0.0.1:62595` and `Host:` lines, stays:
  it isn't a link.
- Bytes that aren't text pass unchanged. The rewrite works on bytes, every form is ASCII and starts
  with `http`, and invalid UTF-8 needs no decoding.

### Where: pipes, terminals and consoles

| The command's streams | The command gets |
|-----------------------|------------------|
| stdout or stderr to a pipe or a file | a pipe for it, which ssoxy reads, rewrites and writes to its own stdout or stderr |
| stdin and stdout both the terminal, ssoxy's job in front of it, on Linux and macOS | a pseudo-terminal of its own, as under `script`, `ssh -t` or `docker run -t` |
| otherwise stdout or stderr the terminal, on Linux and macOS | a pseudo-terminal of the same size for that output, which ssoxy reads |
| a Windows console | the console itself, untouched |

ssoxy uses `posix_openpt`, which every libc has, rather than `openpty`, which glibc 2.28 (the
release builds' floor) keeps in `libutil`.

#### A terminal of its own

When the command's stdin and stdout are both the terminal and ssoxy's job is the one in front of
it (`tcgetpgrp`), as when a user runs it by hand, the command runs on a pseudo-terminal of its
own: its stdin, stdout and controlling terminal, and its stderr when that is the terminal too, in
a session of its own. The pseudo-terminal starts with the
real terminal's modes and size. ssoxy sets the real terminal raw, passes every key to the
pseudo-terminal as typed, and copies the size on every `SIGWINCH`. Everything the command does to
its terminal stays there: `stty`, a curses program's modes, the jobs of a shell in the command and
which of them is in front. Nothing has to be copied back to the real terminal.

- Ctrl-C, Ctrl-Z and Ctrl-\ reach the pseudo-terminal as bytes, which it turns into signals for the
  command's foreground job, as the real terminal would.
- When the command's job stops, ssoxy waits until its output pauses for 100 ms (500 ms at most),
  which gives a full-screen program time to leave the alternate screen. Then it puts the real
  terminal back and stops its own job, and the shell that started ssoxy, or the script around it,
  sees the stop. ssoxy sends that stop once and waits for the continue: macOS stops the sender
  inside `kill()`, so a second stop would take a second `fg`. For a job no shell could continue,
  orphaned, the kernel lets the stop pass; no continue comes, and after 100 ms the command goes on.
- On `fg`, ssoxy sets the terminal raw again, copies the size, and continues the command. On `bg`,
  it continues the command and leaves the terminal to the job in front: its thread for the keys
  blocks `SIGTTIN`, so a read in the background fails with `EIO` where it would stop ssoxy. The
  command's output still shows. That thread then checks every 50 ms whether ssoxy is back in front,
  and takes the terminal back itself: zsh 5.9 and macOS's bash 3.2 send no `SIGCONT` when `fg`
  brings back a job that is already running; bash 5 does. On macOS a read also fails with `EIO`
  if anything wakes it while ssoxy is stopped, such as a change of the terminal's modes, since XNU
  checks the front again after every wakeup; the thread then finds ssoxy in front and reads on.
- `kill %1` on the stopped job sends `SIGTERM` and then `SIGCONT` to ssoxy's job. ssoxy passes the
  `SIGTERM` on and continues the command's session leader, which is stopped with the command in a
  session of its own, so the command gets it.
- When the command dies of a Ctrl-C, ssoxy puts the terminal back and dies of `SIGINT` itself,
  after sending it to its own job: a script that runs ssoxy then stops, as it would without ssoxy
  ([#78](https://github.com/felipecrs/ssoxy/pull/78)).
- ssoxy's own messages on stderr end in `\r\n` while the terminal is raw.
- ssoxy puts the terminal back when the command exits, on an error, a panic (release builds abort
  on one, so a panic hook does it), a stop, `SIGINT` or `SIGTERM`. A signal it doesn't catch, such
  as `SIGKILL`, `SIGQUIT` or `SIGHUP`, leaves the terminal raw, as `SIGKILL` does `script` and
  `ssh`; `reset` or `stty sane` fixes it. A `SIGSTOP` from elsewhere leaves it raw too, until an
  interactive shell puts back its own modes; continued in front, ssoxy makes it raw again. Out of
  the front, after a `bg`, ssoxy leaves the modes to the shell in front: setting them would stop
  it.
- Only the job in front of a terminal may set its modes and read its keys. ssoxy started with `&`,
  or under `timeout` in a script, which runs it in a process group of its own, would stop at
  either, so the command then gets the terminal for its output only, as below. With `--mcp`,
  stdin is the host's, and the command never gets a terminal of its own.

The command doesn't lead its session itself. Its parent, ssoxy, is in another session, so a
session leader's process group is orphaned, and Linux discards the terminal's stop signals for an
orphaned group: in WSL, `sleep 30` and vim run as session leaders on a pseudo-terminal kept running
after Ctrl-Z. So the child that ssoxy starts leads the session and forks the command into a process
group of its own, the pseudo-terminal's foreground job, whose parent is now in the same session.
That leader waits for the command, stops when it stops so that ssoxy sees it, passes on the
`SIGHUP`, `SIGINT` and `SIGTERM` it gets, and then dies the way the command died. On Linux the
command gets `SIGKILL` if the leader dies; on macOS the kernel sends it `SIGHUP`.

Before this, the command shared the real terminal and got a pseudo-terminal for its output alone.
ssoxy then had to copy the modes the command set on its output to the real terminal, and the size
the other way, and a shell with job control in the command broke both. Measured in WSL by a Python
driver standing in for the user's terminal, with an interactive bash running each scenario
directly, under that design (f43a07b) and under this one:

| Scenario | Direct | f43a07b | This design |
|----------|--------|---------|-------------|
| Ctrl-Z at the prompt of an interactive bash under ssoxy | ignored, bash answers | stops ssoxy, bash never answers | ignored, bash answers |
| `echo plain words; echo $U` in an interactive zsh | the lines, then the prompt | the prompt first, then the lines | the lines, then the prompt |
| `echo` in zsh after `stty tostop` | shown, prompt back | not shown | shown, prompt back |
| A resize, then the size in zsh | 50 132 | 50 132 | 50 132 |
| vim then `:q` in zsh, 10 times | prompt clean 10/10 | 10/10 | 10/10 |
| A curses program in zsh, then `stty -g`, 3 times | modes as before 3/3 | 3/3 | 3/3 |
| vim, Ctrl-Z, `fg`, `:q!` | stopped in 0.15 s, alternate screen left first | 0.25 s, the same | 0.25 s, the same |
| `sleep 30`, Ctrl-Z, `fg`, Ctrl-C | exit 130 | 130 | 130 |
| A loop of ssoxy runs, Ctrl-C | the loop stops | stops | stops |
| ssoxy in the background, a resize, the job in front counts `SIGWINCH` | 1 | 2 | 1 |

#### Output only

When stdin isn't a terminal, or ssoxy's job isn't in front of it, but stdout or stderr is, as in
`cat x | ssoxy run -- cmd`, the command can't have a terminal of its own: the keyboard, if it
reads one, is the real terminal, through `/dev/tty`. It gets a pseudo-terminal for its output
only, and its controlling terminal and process group stay the real terminal's. Output processing
is off on that pseudo-terminal, so `\n` reaches the real terminal as written and gets its `\r`
there once.

- ssoxy copies the real terminal's size to the pseudo-terminal at start and on every `SIGWINCH` or
  `SIGCONT`, and then sends a `SIGWINCH` to its own job, since no session has that pseudo-terminal
  as its controlling terminal. Never to the terminal's job in front, which may be another job.
- On Ctrl-Z, the terminal stops the command and ssoxy together. ssoxy catches its `SIGTSTP`, waits
  for the command to stop, then for its output to pause as above, and stops itself with `SIGSTOP`.
  A `SIGTSTP` to ssoxy alone, while the command runs on, doesn't stop it: that would stop the
  command's output.
- ssoxy writes with `SIGTTOU` blocked, so that under `stty tostop` the output goes on while another
  job holds the terminal's foreground. POSIX lets a write through when the signal is blocked.

macOS throws away what the command wrote to a pseudo-terminal and ssoxy hasn't read yet when the
last fd of the command's end closes, so a command's last line could go missing as it exits. There
ssoxy keeps that end open itself, and stops reading once the command has exited and nothing has
come for 100 ms. Linux keeps the data, and ends the stream when the command's end closes.

When stdout and stderr are the same file, pipe or terminal (`2>&1`), the command gets one pipe or
pseudo-terminal for both, so their lines keep the order the command wrote them in. ssoxy compares
device and inode on Unix and `CompareObjectHandles` on Windows.

A Windows console stays the command's. A pseudo-console (ConPTY) would give it a console that
ssoxy reads, but:

- The console of a pseudo-console takes the keyboard's Ctrl-C away from the command. ssoxy would
  have to read the real console's input and pass every key on, Ctrl-C included, which has to reach
  the scripts that run the command directly
  ([#78](https://github.com/felipecrs/ssoxy/pull/78)).
- std can't start a process with one. `CreateProcess` needs the
  `PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE` attribute, which `CommandExt::spawn_with_attributes` takes
  only on nightly ([rust-lang/rust#114854](https://github.com/rust-lang/rust/issues/114854)). And
  when one handle is redirected, std sets `STARTF_USESTDHANDLES` with ssoxy's own handles for the
  others, which then write to the real console instead of the pseudo-console. ssoxy would have to
  call `CreateProcessW` itself, job object and all.

So a command that prints to a Windows console still shows local URLs there. Its output to a pipe,
which is how an MCP host or a script reads it, is rewritten on every OS.

### Streaming

- ssoxy writes and flushes each read as soon as it is rewritten, and adds no buffering by line.
- ssoxy finds `http` with a vectorized substring search, and looks further only where `:` or `%`
  follows, as in every form. Text full of `h`s and other URLs costs little: the search alone took
  0.07 s for 256 MiB of log lines, against 0.94 s when it stopped at every `h`.
- A URL is rewritten whatever comes before it: an escape sequence (`ESC[36m`), a JSON `\n`, an
  encoded space (`%20`), or a letter.
- What may still become a match at the end of a read waits for the next read: from an `h` up to a
  whole local origin, but for an `h` that ends an escape sequence (`ESC[?25h`), until the byte after
  it shows whether the host or port goes on. A digit after the port, or a letter, digit, `-` or `_`
  after `ssoxy.invalid`, goes on, and so does `.` or `:` before a letter or digit. Anything else
  ends the match at once, so a URL followed by a newline, a space, `/` or `"` doesn't wait. If no
  read comes within 20 ms, what waits goes out as is, so a prompt that ends in `h` still shows. A
  URL that the command writes in two parts more than 20 ms apart stays local: in the measurement
  below, a 5 ms gap was rewritten and a 200 ms gap was not.
- When the command exits, ssoxy copies all it wrote, however slowly ssoxy's own output is read
  (`| less`), and returns the command's exit code, as before. A process the command left running
  may hold the pipe open, or write on. ssoxy stops once nothing has come for 100 ms, or 500 ms
  after the command exited, not counting the time it spends writing out what the command itself
  wrote: that fits in a pipe's buffer and the reads queued behind it, about 2 MiB. With `yes` left
  running in WSL, ssoxy exited 0.5 s after the command, into `/dev/null` and through `| cat` alike.
- When whoever reads ssoxy's output stops (`| head`), ssoxy stops reading the command's pipe, so
  the command's next write fails as it would have without ssoxy. On Linux, `yes` exits with 141
  (`SIGPIPE`).
- With pipes, signals don't go through the relay: Ctrl-C reaches the command from the terminal, as
  before. On a terminal of its own, the command's terminal sends it.
- After a stop signal, what the command last wrote gets 900 ms to go out, then ssoxy exits: an MCP
  host that stops its server may have stopped reading as well. ssoxy writes its output on threads
  of its own, since the tokio runtime waits for a write on its blocking pool as ssoxy exits. In WSL,
  with a reader that never read, ssoxy exited 910 ms after a SIGTERM; writing through tokio's
  stdout, it stayed until the reader closed.

### MCP

From server to host, the stdout rewrite is enough: JSON-RPC is text, and the JSON-escaped form is
one of the forms. ssoxy doesn't parse messages for this.

From host to server, ssoxy maps the site's origin back in every form the output rewrite knows, in
every message: to `{url}`'s address when the command was given `{url}`, else to
`http://ssoxy.invalid`. A resource URI (`resources/read`) is the server's own name for something it
listed, so one that went out as the site's has to come back as the server knows it. A link the
server returned comes back in a tool's arguments the same way, and the server would call the site's
URL directly, skipping ssoxy and sending the site the per-run token as its credentials. The cost is
a link that a tool stores, such as one in a dashboard or a ticket: it gets the local address, which
is dead after the run. The tools measured take IDs, not URLs: none of mcp-jenkins' 36 tools has a
URL parameter. The host, or the model behind it, may write the origin back in another case or with
its default port (`HTTPS://App.Example.org:443`), so those match too.

ssoxy maps back only with `--mcp`, or a site's `"mcp": true`. To map back, ssoxy reads stdin and
gives the command a pipe of its own, and a reader can't stop at what the command would have read:
it takes what is there. Lines meant for what runs after the command are then gone, such as the next
lines of `while read -r h; do ssoxy run … -- cmd "$h"; done < hosts`, or what a shim reads after
starting ssoxy. With the relay on, `printf '1\n2\n' | ssoxy run … -- true` left nothing for the
next reader; with stdin left to the command, both lines. Without `--mcp`, the command reads ssoxy's
own stdin, as it would without ssoxy.

An earlier version turned the relay on by itself, from the host's first message when stdin was a
pipe or a socket. The
[stdio transport](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports/stdio)
sends a JSON-RPC message per line, and the first names MCP: `initialize` up to protocol 2025-11-25,
and from 2026-07-28 any request, which carries its protocol version in `_meta`. But to see that
line, ssoxy read every piped stdin, MCP host or not, and took lines from scripts as above. A server
run without `--mcp` gets the site's URLs back and may call the site with the token, which means
nothing to the site (see below), so the recipes for MCP hosts set it.

ssoxy doesn't track which URLs it rewrote, so every site URL goes back. A server that lists
resources under the site's own URLs, taken from what the site answered, would get back local ones
it never listed: this is for a server that builds them from the address it was given. One given
both `{url}` and `{proxy}` gets them back as `{url}`'s.

For any other command, a URL that comes back goes as it is: the user pastes a printed link into a
CLI, which may call it with the token. The site then gets a credential that means nothing to it:
the token is valid only for that run and only on `127.0.0.1`, and it goes only to the site the user
named. SECURITY.md says the same.

`--no-rewrite` leaves the command ssoxy's own stdin, stdout and stderr, as before. It is for output
whose framing counts bytes: a language server's or debug adapter's `Content-Length` gives the
length of the message after it, and a rewritten URL changes that length.

Since ssoxy sees each of an MCP host's messages, it is also where a stdio server could later get the
`-32042` error for a URL the user must open, as the bridge sends for its sign-in page (ADR 0014).

### Response bodies and `Location`

Unchanged. The proxy turns a `Location` that points at the site into the local URL, so the command
follows the redirect through ssoxy, and the output rewrite then shows the site's. Bodies name the
site already. `Link` and `Content-Location` headers keep the site's URL, so a command that follows
them goes around ssoxy; none of the tools measured does.

## Alternatives considered

- A per-run certificate authority, with ssoxy terminating TLS for the site's real host. The command
  would use the site's own URL and print it with no rewriting, and `kubectl` and `gh`, which send
  their tokens only over HTTPS (ADR 0013), could use ssoxy. But each runtime has to trust the CA,
  and they don't agree. Measured on Windows 11 against a local HTTPS server with a private CA:

  | Client | Variable | Trusts the run's CA | Other HTTPS sites |
  |--------|----------|---------------------|-------------------|
  | Go 1.27.4 | `SSL_CERT_FILE` | yes | fail: the file replaces the Windows store (`https://example.com` failed) |
  | Go 1.24.6 (vault-mcp-server 0.2.0) | `SSL_CERT_FILE` | no: on Windows and macOS, Go before 1.27 reads only the platform store | unaffected |
  | Node.js 26.14 | `NODE_EXTRA_CA_CERTS` | yes | yes: it adds to the bundled roots |
  | Python 3.15 `urllib` | `SSL_CERT_FILE` | yes | yes |
  | curl 8.23 in Windows (Schannel) | `CURL_CA_BUNDLE`, `SSL_CERT_FILE` | no: it ignores both | unaffected |

  Go 1.27's `x509sslcertoverrideplatform=1` default makes `SSL_CERT_FILE` replace the platform
  store, so trusting the CA breaks every other HTTPS call of a Go tool. gh 2.106.0, vault 2.2.2,
  github-mcp-server 2.3.0 and teamcity 1.9.1 are all built with Go 1.27. Windows' own curl can't be
  made to trust it at all. The CA's key would also be a new secret to guard. Rejected for this; it
  may come later for `kubectl` and `gh` alone, with this rewrite still covering everything else.
- Leaving terminals alone and rewriting only pipes. The user at a terminal is the one who clicks a
  printed link, and on Linux and macOS a pseudo-terminal of its own gives the command what it saw
  before.
- A pseudo-terminal for the command's output alone, with the real terminal as its stdin and
  controlling terminal, as an earlier version of this did. ssoxy then has to keep modes and size in
  step, and a shell with job control in the command breaks both: see the table above.
- Rewriting by line. A prompt or a progress bar redrawn with `\r` has no line end, and would wait.
  Holding back only what may start a URL delays nothing else.
- Parsing the server's JSON-RPC messages to rewrite their strings. The byte rewrite already covers
  the JSON-escaped form, without re-serializing every message.
- Mapping back only resource URIs. A link the server returned comes back in a tool's arguments
  too, and the server would then call the site directly, with the token.
- Mapping back only the URIs that ssoxy rewrote. A host builds URIs from a server's URI templates
  (`resources/templates/list`) too, and ssoxy never sees those go out.
- Parsing `Content-Length` framing to fix the lengths up. LSP is the one protocol seen with it, and
  a language server has no site URLs to show; `--no-rewrite` covers it.

## Consequences

- Links that a command prints, logs or returns to an MCP host work after the run ends, on every OS
  for pipes and files, and in Linux and macOS terminals.
- A Windows console still shows local URLs.
- A command whose stdout or stderr went to a file now writes to a pipe. One that seeks on its
  output, or checks for a regular file, behaves as it would in a pipeline.
- A process that the command leaves running writes into a pipe that nobody reads once ssoxy has
  exited, and gets `EPIPE`, or `SIGPIPE` on Unix, which ends a Go program that writes to its stdout
  or stderr. In a Linux or macOS terminal it writes into the pseudo-terminal ssoxy closed, and gets
  `EIO`: in WSL, an `echo` 1 s after the command exited failed with "I/O error". Either way what it
  prints then is lost. Before, it wrote to the terminal or file directly.
- A URL written in two parts more than 20 ms apart stays local.
- A user who prints `{url}` to see the proxy's address sees the site's.
- Output takes longer to get through. On Windows 11 (16 threads, release builds, medians of 7 runs
  in three rounds), 256 MiB of log lines, each with an `https://` link, took 0.29 s into a file
  through ssoxy, against 0.12 to 0.14 s when the command wrote the file itself; 64 MiB of nothing
  but local URLs took 0.16 to 0.18 s against 0.04 to 0.06 s. 200,000 short writes took no longer.
  In WSL on the same machine, the log lines took 0.26 to 0.30 s against 0.10 s.
- A language server or debug adapter, whose messages count their bytes, needs `--no-rewrite`.
- ssoxy's own messages on stderr and the command's, which ssoxy now copies, may come out in a
  slightly different order.
- The TeamCity CLI's `--web` opens the local URL in the browser, which ssoxy refuses, as it refuses
  every request from a browser. The CLI doesn't print that URL, so there is nothing to rewrite.
- Run from a Linux or macOS terminal, the command has a terminal of its own, and shells, job
  control, prompts and full-screen programs work as without ssoxy. The real terminal is raw while
  it runs, so a `SIGKILL` to ssoxy leaves it raw until `reset`.
- With only its output on a terminal, on a resize a command that asks for the size at once may draw
  one frame at the old size, then redraws on the second `SIGWINCH` ssoxy sends. Other processes in
  the job get that one too.
- With stdin a pipe and stderr a terminal, a program that reads its keys from stderr gets none: in
  WSL, `echo hi | ssoxy run -- vim -` didn't take `:q!`. `--no-rewrite` runs it as before.
- Under `stty tostop`, ssoxy in the background with only the command's output on the terminal
  still shows it, where the command alone would stop until `fg`.
- In a macOS terminal, ssoxy exits 100 ms after the command, once nothing more has come.
