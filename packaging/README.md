# Packaging

Templates for installing ssoxy from a package manager. The install page lists only the ways that
work today, so each section below ends with what to add there once its channel is live.

## Homebrew

`homebrew/ssoxy.rb.in` is the formula for `felipecrs/homebrew-tap`. The `homebrew-tap` job of
`.github/workflows/ci.yaml` fills in each release's version and SHA-256s and commits the result to
`Formula/ssoxy.rb` in the tap. The job runs only while the repository variable `HOMEBREW_TAP` is
`true`, so nothing happens until the steps below are done.

One time, by the repository owner:

1. Create the public repository `felipecrs/homebrew-tap`, with a `main` or `master` branch that
   has a commit (a README is enough).
2. Create a fine-grained token that can read and write the contents of that repository only.
3. Create the environment `homebrew-tap` in this repository, limit it to release tags, and add the
   token as its secret `HOMEBREW_TAP_TOKEN`.
4. Set the repository variable `HOMEBREW_TAP` to `true`.
5. Put the current release in the tap by hand, since the job runs on the next tag: copy the template
   to `Formula/ssoxy.rb`, with the version and the SHA-256s from the release's `SHA256SUMS`.

Then add this to the install page, as a row in the table and a section:

````md
## With Homebrew

```sh
brew install felipecrs/tap/ssoxy
```

Homebrew installs on macOS and Linux. `brew upgrade ssoxy` updates it.
````

The template was tested with `brew style`, `brew audit`, `brew install` and `brew test` against the
v0.10.0 Linux x86_64 archive. The macOS and ARM branches follow the same shape but were not run.

## winget

`winget/` holds the manifest of v0.10.0 as a portable package, so winget puts `ssoxy.exe` on `PATH`.
`winget validate --manifest packaging/winget` accepts it. Nothing here has been sent to
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs).

To send the first version, the repository owner:

1. Forks `microsoft/winget-pkgs` and copies these three files to
   `manifests/f/Felipecrs/Ssoxy/0.10.0/`, or a newer version with its URLs and SHA-256s.
2. Opens a pull request. winget's maintainers review it.

Once it is in, have the release workflow send each new version with a tool made for it, such as
`wingetcreate` or `komac`, and a token kept for that. Then add this to the install page:

````md
## With winget

```powershell
winget install Felipecrs.Ssoxy
```
````
