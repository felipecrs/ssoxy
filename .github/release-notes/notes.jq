# A release's notes, from the "Release notes" section of each pull request it merged.
#
# Input: {repo, owner, tag, previous, extension, commits: [{sha, subject, pr}]}, from notes.sh.
# Each pull request's notes land under the heading of their kind. Pull requests without notes
# ("N/A") and bot pull requests fold into one list at the end; those with no section, or an empty
# one, are listed by title under "Other changes".
#
# Given {body} instead, it checks one pull request's body and prints what is wrong, if anything.

def kinds: ["Breaking", "Security", "Added", "Changed", "Fixed"];
def heading: {Breaking: "Breaking changes", Security: "Security", Added: "New", Changed: "Changed", Fixed: "Fixed"}[.];

# The lines under the body's "Release notes" heading, without HTML comments, or null without one.
def section:
  (. // "" | gsub("\r"; "") | gsub("<!--.*?-->"; ""; "s") | split("\n")) as $lines
  | ($lines | map(test("^#{1,6}\\s*release notes:?\\s*$"; "i")) | index(true)) as $start
  | if $start == null then null
    else $lines[$start + 1:] | (map(test("^#{1,6}\\s")) | index(true)) as $end | .[:$end]
    end;

# One string per top-level bullet. Lines under a bullet stay with it, indented under it.
def items:
  reduce (.[] | select(test("\\S")) | sub("\\s+$"; "")) as $line ([];
    if ($line | test("^[-*]\\s")) or length == 0 then . + [$line | sub("^[-*]\\s+"; "")]
    else .[length - 1] += "\n  " + ($line | sub("^\\s+"; ""))
    end);

def nothing: length == 0 or (length == 1 and (.[0] | test("^(n/?a|none)\\.?$"; "i")));

# {kind, text}; a note that names no kind counts as a change.
def note:
  first((kinds[] as $kind | select(test("^\\**" + $kind + ":\\**\\s"; "i")) | {kind: $kind, text: sub("^[^:]+:\\**\\s*"; "")}), {kind: "Changed", text: .});

def link: "[#\(.number)](\(.url))";

def check:
  (.body | section) as $section
  | if $section == null then
      "The body has no \"## Release notes\" section. Write one note per user-facing change, each starting with Breaking:, Security:, Added:, Changed: or Fixed:, or N/A when users won't notice the change."
    elif ($section | items) == [] then
      "The \"## Release notes\" section is empty. Write N/A if users won't notice the change."
    elif ($section | items | nothing) then empty
    else $section | items[] | select(test("^\\**(" + (kinds | join("|")) + "):\\**\\s"; "i") | not)
      | "This note names no kind; start it with Breaking:, Security:, Added:, Changed: or Fixed:: \(split("\n")[0])"
    end;

def render:
  . as $release
  | [.commits[]
      | if .pr == null then {other: "\(.subject) (\(.sha[:7]))"}
        else .pr as $pr
          | ($pr.body | section) as $section
          | ($section // [] | items) as $items
          | if $pr.author.__typename == "Bot" or ($items != [] and ($items | nothing)) then
              {other: "\($pr.title) (\($pr | link))"}
            elif $items == [] then
              {unsorted: "\($pr.title) (\($pr | link))"}
            else
              $items[] | note
              | (.text | split("\n")) as $lines
              | .text = ([$lines[0] + " (\($pr | link)"
                  + (if $pr.author == null or $pr.author.login == $release.owner then "" else " by @\($pr.author.login)" end) + ")"]
                  + $lines[1:] | join("\n"))
            end
        end] as $entries
  | [$entries[] | select(.kind)] as $notes
  | [$entries[] | .other // empty] as $others
  | [$entries[] | .unsorted // empty] as $unsorted
  | [
      (if .extension then
        "This release updates the browser extension. Chrome and Edge install the new version on their own once their store review passes, which can take a few days."
      else empty end),
      (if $notes == [] and $unsorted == [] and (.extension | not) then "Nothing in this release changes how ssoxy works for you." else empty end),
      (kinds[] as $kind | [$notes[] | select(.kind == $kind) | "- " + .text]
        | select(length > 0) | "## \($kind | heading)\n\n" + join("\n")),
      # Merged without a "Release notes" section, so they may still matter to users: listed, not folded.
      (if $unsorted == [] then empty else "## Other changes\n\n" + ($unsorted | map("- " + .) | join("\n")) end),
      (if $others == [] then empty else
        "<details>\n<summary>Internal changes and dependency updates (\($others | length))</summary>\n\n"
        + ($others | map("- " + .) | join("\n")) + "\n\n</details>"
      end),
      "---\n\n[Install](https://github.com/\(.repo)#install) · [Verify a download](https://github.com/\(.repo)/blob/master/SECURITY.md#release-integrity)"
        + (if .previous == "" then "" else " · [Full changelog](https://github.com/\(.repo)/compare/\(.previous)...\(.tag))" end)
        + "\n\n`ssoxy-web-store.zip` is the browser extension as it goes to the Chrome Web Store and Edge Add-ons."
    ]
  | join("\n\n");

if has("body") then check else render end
