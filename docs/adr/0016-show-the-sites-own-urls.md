# ADR 0016: The command's output names the site

Status: proposed (2026-12-03)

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

The `mcp` bridge needs nothing: it talks to the remote MCP server with the site's `Host`, so the
server's answers name the site, and the host never sees a local address.

## Decision

ssoxy rewrites the command's stdout and stderr as they go by, for `run` and every shim. For a
stdio MCP server, `--mcp` also maps resource URIs from the host back to their local form.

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

| The stream goes to | The command gets |
|--------------------|------------------|
| a pipe or a file | a pipe, which ssoxy reads, rewrites and writes to its own stdout or stderr |
| a terminal, on Linux and macOS | a pseudo-terminal of the same size, which ssoxy reads |
| a Windows console | the console itself, untouched |

The pseudo-terminal covers only stdout and stderr. The command's stdin, controlling terminal and
process group stay the real terminal's, so the keyboard, Ctrl-C and job control reach the command
as before. Output processing is off on the pseudo-terminal, so `\n` reaches the real terminal as
written and gets its `\r` there once. ssoxy uses `posix_openpt`, which every libc has, rather than
`openpty`, which glibc 2.28 (the release builds' floor) keeps in `libutil`.

What the command sets on its terminal has to reach the real one. A full-screen program built on
ncurses (tig, htop, Python's `curses`) turns off echo and line editing on its output, now the
pseudo-terminal, while it reads the keyboard from the real terminal. Measured in WSL, that left the
real terminal with `ECHO` and `ICANON` on: keys echoed, and came a line at a time. So after each
chunk of output, and once when the command has exited, ssoxy reads the pseudo-terminal's modes, and
sets on the real terminal the flags and control characters that changed since the last read. What
the command set on the real terminal through its stdin stays.

ssoxy copies the real terminal's size to the pseudo-terminal at start and on every `SIGWINCH`. The
command gets the terminal's `SIGWINCH` at the same moment, and may ask for the size before ssoxy has
copied it. No session has the pseudo-terminal as its controlling terminal, so the kernel sends no
`SIGWINCH` when ssoxy sets its size. ssoxy sends one to its process group, the command's job, once
the size has changed; its own handler then finds nothing to change.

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
- The start of a form at the end of a read waits for the next read. If none comes within 20 ms, it
  goes out as is, so a prompt that ends in `h` still shows. A URL that the command writes in two
  parts more than 20 ms apart stays local: in the measurement below, a 5 ms gap was rewritten and a
  200 ms gap was not.
- When the command exits, ssoxy copies all it wrote, however slowly ssoxy's own output is read
  (`| less`), and returns the command's exit code, as before. A process the command left running
  may hold the pipe open, or write on. ssoxy stops once nothing has come for 100 ms, or 500 ms
  after the command exited, not counting the time it spends writing out what the command itself
  wrote: that fits in a pipe's buffer and the reads queued behind it, about 2 MiB. With `yes` left
  running in WSL, ssoxy exited 0.5 s after the command, into `/dev/null` and through `| cat` alike.
- When whoever reads ssoxy's output stops (`| head`), ssoxy stops reading the command's pipe, so
  the command's next write fails as it would have without ssoxy. On Linux, `yes` exits with 141
  (`SIGPIPE`).
- Signals don't go through the relay. Ctrl-C reaches the command from the terminal, as before.
- After a stop signal, what the command last wrote gets 900 ms to go out, then ssoxy exits: an MCP
  host that stops its server may have stopped reading as well. ssoxy writes its output on threads
  of its own, since the tokio runtime waits for a write on its blocking pool as ssoxy exits. In WSL,
  with a reader that never read, ssoxy exited 910 ms after a SIGTERM; writing through tokio's
  stdout, it stayed until the reader closed.

### MCP

From server to host, the stdout rewrite is enough: JSON-RPC is text, and the JSON-escaped form is
one of the forms. ssoxy doesn't parse messages for this.

From host to server, `run --mcp` reads the host's messages, one per line, and passes each on. It
maps back only the URI of `resources/read`, `resources/subscribe` and `resources/unsubscribe`
(`params.uri`), and of `completion/complete` (`params.ref.uri`), and only when it starts with the
site's origin. A resource URI is the server's own name for something it listed, so one that went
out as the site's has to come back as the server knows it: as `{url}`'s address when the command
was given `{url}`, else as `http://ssoxy.invalid`. Every other message passes as the host sent it.
A site URL in a tool's arguments is often data that the tool stores, such as a link in a dashboard
or a ticket, and the local address would be wrong there for everyone, long after the run. The
tools measured take IDs, not URLs: none of mcp-jenkins' 36 tools has a URL parameter.

ssoxy doesn't track which URIs it rewrote, so every resource URI on the site goes back. A server
that lists resources under the site's own URLs, taken from what the site answered, would get back
local ones it never listed: `--mcp` is for a server that builds them from the address it was
given. One given both `{url}` and `{proxy}` gets them back as `{url}`'s.

ssoxy reads the host's messages only with `--mcp`, and doesn't guess from the first one: a script
that reads JSON lines from stdin gets them as sent. Since `--mcp` sees each of the host's messages,
it is also where a stdio server can later get the `-32042` error for a URL the user must open, as
the bridge is to send it.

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
  printed link, and on Linux and macOS a pseudo-terminal, with its modes and size kept in step
  with the real terminal, gives the command what it saw before, but for bash's job control.
- Rewriting by line. A prompt or a progress bar redrawn with `\r` has no line end, and would wait.
  Holding back only what may start a URL delays nothing else.
- Parsing the server's JSON-RPC messages to rewrite their strings. The byte rewrite already covers
  the JSON-escaped form, without re-serializing every message.
- Mapping every site URL in the host's messages back to the local one. Stored links would point at
  a proxy that is gone.
- Mapping back only the URIs that ssoxy rewrote. A host builds URIs from a server's URI templates
  (`resources/templates/list`) too, and ssoxy never sees those go out.
- A flag to turn the rewrite off. No case has come up where a user wants to see the local URL,
  except when debugging ssoxy itself, and the flag is easy to add when one does.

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
  in three rounds), 256 MiB of log lines, each with an `https://` link, took 0.54 to 0.69 s into a
  file through ssoxy, against 0.21 to 0.24 s when the command wrote the file itself; 64 MiB of
  nothing but local URLs took 0.23 to 0.28 s against 0.11 to 0.12 s. A prompt reached a reader 57
  to 66 ms after ssoxy started, against 53 to 66 ms before, so the relay adds no delay that shows
  next to startup.
- ssoxy's own messages on stderr and the command's, which ssoxy now copies, may come out in a
  slightly different order.
- The TeamCity CLI's `--web` opens the local URL in the browser, which ssoxy refuses, as it refuses
  every request from a browser. The CLI doesn't print that URL, so there is nothing to rewrite.
- On a resize, a command that asks for the size at once may draw one frame at the old size, then
  redraws on the second `SIGWINCH` ssoxy sends. Other processes in the job get that one too.
- A command that changes its terminal's modes without printing anything after gets the real
  terminal changed only at its next output, or when it exits.
- In a macOS terminal, ssoxy exits 100 ms after the command, once nothing more has come.
- An interactive bash under `run` in a Linux or macOS terminal has no job control (Ctrl-Z, `fg`):
  bash takes its terminal from stderr, now a pseudo-terminal of no session. zsh and dash keep it,
  measured in WSL.
