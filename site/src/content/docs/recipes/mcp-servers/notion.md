---
title: "Notion (as a guest)"
description: "Read Notion pages as a workspace guest with your browser's sign-in: ssoxy web, or an unofficial MCP server on Notion's web API. What Notion's own tools refuse a guest, and a live check for guests."
---

A Notion guest reads the pages shared with them in the browser, and Notion's own routes for tools
and agents refuse them. Your browser is signed in, though, and ssoxy lends that session to a
program. This page covers two ways to use it. `ssoxy web fetch` and the web API calls that the
unofficial MCP server makes were tried with a guest account on 2026-12-09, and the MCP server itself
on 2026-12-10: what was tested, and the check a guest can run, are at the end.

## What a guest can't use

| Route | A guest? | Why |
|-------|----------|-----|
| Notion's hosted MCP server, `https://mcp.notion.com/mcp` | No | [Notion's FAQ](https://developers.notion.com/guides/mcp/get-started-with-mcp#faqs): only workspace members can connect, and Notion refuses a guest's authorization |
| The official open-source server (`@notionhq/notion-mcp-server`) and any server that asks for an integration token | No, alone | An [internal connection](https://developers.notion.com/guides/connections-and-tokens/internal-connections) takes a workspace owner, and guests can't own one. An owner could create a token and hand it over |
| A personal access token, and the `ntn` CLI | No | [Notion's docs](https://developers.notion.com/guides/connections-and-tokens/personal-access-tokens#who-can-create-pats): guests and restricted members can't create one or run `ntn login` |

Read on 2026-12-09. Notion also calls the open-source server no longer actively maintained.

## Allow Notion in the extension

[Set up the extension](/getting-started/extension/) in the browser where you read Notion, then open
`https://app.notion.com`, click the ssoxy icon and allow it. If the popup offers the parent domain
`notion.com`, allow that too.

Notion is moving its web app from `www.notion.so` to `app.notion.com`: a Notion engineer wrote in
August 2026 that the old domain is being decommissioned
([react-notion-x#710](https://github.com/NotionX/react-notion-x/issues/710)), and a
`www.notion.so` link redirects to `app.notion.com/p/...` when the request carries a browser's
User-Agent, with the workspace and title in front of the ID or without. `curl`'s own User-Agent got
a `200` and no redirect (checked 2026-12-09). Use `app.notion.com` links, or allow both hosts.

## Read pages with ssoxy web

The `fetch` tool of [`ssoxy web`](/web/) loads a page in your browser, signed in as you, and
returns it as Markdown. It works for a guest because it needs no token and no API: the page loads
as it does when you open it. Add the server to your MCP host once:

```json
{
  "mcpServers": {
    "web": {
      "command": "ssoxy",
      "args": ["web", "mcp"]
    }
  }
}
```

Then give the agent a link, copied from the browser's address bar:
`https://app.notion.com/p/<page-id>`. From a shell:

```sh
ssoxy web fetch 'https://app.notion.com/p/<page-id>' --max-length 5000
```

Three things to expect:

- Notion draws a page with scripts after it loads. ssoxy reads the page once its text stops
  changing, which could come before Notion has drawn the page's body. In the
  [test](#what-was-tested) the answer held the body. A bad answer would be only the sidebar
  (Search, Home, Inbox) or an `empty_page` error. Step 2 of the
  [check](#live-check-for-a-guest-account) tells which you get.
- `fetch` reads one page by link. It can't search the workspace, and it reads a database as the
  page shows it.
- The tab opens in the background in your browser and closes once read.

## An MCP server on Notion's web API

The website itself talks to a web API, authenticated by your session's `token_v2` cookie. Notion
doesn't document or support that API, it can change without notice, and Notion's terms may not
allow using it this way: read them first. Several open-source tools speak it. In the
[test](#what-was-tested), a guest's session reached a page shared with the guest.

[notion-private-mcp](https://github.com/kirvigen/notion-private-api-mcp) 0.2.0 (MIT, Node.js, May
2026) is the one that fits ssoxy: it sends `Cookie: token_v2=<NOTION_TOKEN_V2>` with Node's `fetch`
to a base URL you can set, with no other login. The other open-source tools are libraries
([notion-client](https://www.npmjs.com/package/notion-client)) or keep the cookie in their own
store and hard-code `www.notion.so`
([agent-notion](https://github.com/shhac/agent-notion), a Go CLI).

### Install

```sh
mise use -g node npm:notion-private-mcp
```

Add `@0.2.0` to pin the version. The setup below needs `NODE_USE_ENV_PROXY`, so Node.js must be
v22.21.0 or later, or v24.0.0 or later. [Install the tools ssoxy runs](/guides/install-tools/)
covers the `PATH` your MCP host needs.

### Configuration

Allow the site once, so ssoxy may use your session there: `ssoxy allow add app.notion.com`
([why](/guides/connect-a-tool/)). Then add the server to your MCP host:

```json
{
  "mcpServers": {
    "notion": {
      "command": "ssoxy",
      "args": [
        "run", "https://app.notion.com", "--mcp",
        "--env", "NOTION_TOKEN_V2=ssoxy",
        "--env", "NOTION_PRIVATE_API_BASE=https://app.notion.com",
        "--env", "HTTPS_PROXY={proxy}", "--env", "NO_PROXY=", "--env", "no_proxy=",
        "--env", "NODE_USE_ENV_PROXY=1", "--env", "NODE_EXTRA_CA_CERTS={ca}",
        "--", "notion-private-mcp"
      ]
    }
  }
}
```

The server can't send a header of ssoxy's, so it goes through ssoxy as its HTTPS proxy
([When the tool needs the site's own https:// URL](/guides/connect-a-tool/#when-the-tool-needs-the-sites-own-https-url)).
`NOTION_TOKEN_V2` only has to be non-empty: ssoxy drops the cookie the server sends and sends the
cookies of your browser's session in its place. The real `token_v2` never reaches the server, its
environment or its logs, and the placeholder is no secret.

Its tools are `get_page`, `get_block` and `get_block_children`, which return Notion's raw block
JSON, plus `markdown_to_blocks` and `get_style_documentation`. It has three catches:

- It can write. `create_page`, `append_blocks`, `replace_page_content`, `update_block_text`,
  `delete_blocks` and `sync_markdown_file` change the pages you can edit, and the server has no
  read-only mode. Deny them in your MCP host.
- It has no search. The agent needs a page's link or ID, and walks a page's blocks to read it.
- Its page links point at `www.notion.so`, which redirects.

## What was tested

On 2026-12-09, with a guest account: the browser was signed in as a guest of someone else's
workspace (Notion's banner on a page said "You're a guest in ...'s Notion"). Windows 11, Brave
159.1.101.63, ssoxy built from master (`0.0.0-development`) with its unpacked extension, and
`*.notion.com` allowed in the extension's popup. Unless it says otherwise, an answer is the HTTP
status of a request through `ssoxy run`, or the output of `ssoxy web fetch`. The page was a Notion starter page
shared with the guest.

- `ssoxy web fetch` on the page's `app.notion.com/p/...` link returned the title and the body text
  in 4.9 seconds, with the banner and the buttons of the page around it. The body was there, so
  Notion had drawn it by the time ssoxy read the page.
- `getSpaces` through ssoxy answered `200`, with 15 of the browser's cookies, `token_v2` among them.
  Its answer had a user and a space view, and no space record: this guest belongs to no space. The
  same request with no session answers `401`.
- `loadPageChunk` for the page answered `200` and held its title and body. The same request with
  only the placeholder cookie `token_v2=ssoxy` and no ssoxy answers `200` with an empty
  `recordMap`, as for a page that doesn't exist, which is why step 4 of the check is read with
  step 3 first. A request shaped as notion-private-mcp sends it (User-Agent `node`, the placeholder
  cookie) through ssoxy answered `200` with the page too: Cloudflare didn't turn it away.
- `getRecordValues`, the call notion-private-mcp tries first, answered `500`
  (`MemcachedCrossCellError`) for that page. The server's own source says its fallback, which is
  the `loadPageChunk` call above, exists for this case.
- Notion's own routes refused the same session. `GET https://api.notion.com/v1/users/me`, which the
  official open-source server and `ntn` call, and `POST https://mcp.notion.com/mcp` with an
  `initialize` request, the hosted MCP server, both answered `401` through ssoxy with the browser's
  cookies attached. The cookies don't stand in for the token or the OAuth login those routes ask
  for.

Earlier that day, with a development build of ssoxy on Windows 11:

- ssoxy's proxy tests, with a fake site at an `https://` address and a client that uses ssoxy as
  its HTTPS proxy, as the configuration above does: the session goes to the site, the client's own
  `Cookie` header never does, and another site's page goes without the session. The cookie
  selection tests cover which cookies reach which host: a cookie on `.example.com` reaches the
  host and its subdomains, and a host-only cookie reaches only that host.
- A cookie's value stays out of the command's output and environment, ssoxy's output and the
  files ssoxy writes, in an end-to-end run with the real `ssoxy` binary against a fake site.
- Notion's docs and redirects above, read with `curl` and web search, with no account.
  `POST https://mcp.notion.com/mcp` with no login answers `401`, with an OAuth challenge.
- notion-private-mcp 0.2.0, read before anything ran it (no install scripts; its two dependencies are `@modelcontextprotocol/sdk` and `zod`): its one network call is a `fetch` to the
  base URL, and its one file read is a Markdown file you name.

On 2026-12-10, with a development build of ssoxy on Windows 11 and Brave, signed in as a guest (the
account's role on the page was `comment_only`, through an invite), `notion-private-mcp` 0.2.0 ran
through ssoxy with the configuration above (`ssoxy run ... --mcp`, `node` on its `server.js`), driven
over stdio by a small script. It listed its eleven tools. `get_page`, `get_block` and
`get_block_children` on Notion's default "Getting Started" page returned its title and blocks, with
`"source": "private_api"`, and `markdown_to_blocks` and `get_style_documentation` answered. ssoxy
sent 14 of the browser's cookies, `token_v2` among them, to `app.notion.com`. The write tools
(`create_page`, `append_blocks`, `replace_page_content`, `delete_blocks`, `sync_markdown_file`) all
answered `400 ValidationError`: the guest can only comment on that page, and Notion refused the
change. Reading the page's children afterwards showed nothing had been written.

The same day, the real tools behind Notion's own routes ran through ssoxy with the same session and
a placeholder token (`NOTION_TOKEN` or `NOTION_API_TOKEN`), and each answered `401`: the official
open-source server (`@notionhq/notion-mcp-server` 2.6.1), calling `API-get-self` and `API-post-search`
over stdio; `ntn` 0.23.36, calling `ntn api v1/users/me`; and a hosted-server `initialize` request to
`https://mcp.notion.com/mcp`. ssoxy sent seven cookies to each host, and `token_v2` was not among them:
it isn't set on `api.notion.com` or `mcp.notion.com`. Without ssoxy, the same server and `ntn` call
answered `401 API token is invalid`. `ntn`'s own `login` was not run: it needs a browser sign-in,
and Notion's docs say a guest can't.

Not tested: a write that Notion allows (it needs an account that can edit a page), a database, an
integration token or an OAuth login (a guest can't create either), and any system other than
Windows 11 with Brave. Searching is not a tool of the unofficial server. `token_v2` is among the cookies ssoxy sent to `app.notion.com`; whether it is set on that host alone
or on `notion.com` is second-hand: [CodexBar's notes](https://github.com/steipete/CodexBar/blob/HEAD/docs/notion.md) say
the web app takes it from `app.notion.com`.

## Live check for a guest account

Steps 2 to 4 ran on 2026-12-09 with a guest account, and gave the answers above. Step 5, the MCP
server itself, has not run. Please run these in the browser and account you read Notion with, and
send back the answers marked **Send**. None of them needs you to send a page's content.

1. [Install ssoxy](/getting-started/install/) and the extension, and allow `app.notion.com` as
   above. Pick a page that is shared with you and not published to the web: its Share menu shows
   no Publish or Share to web switch turned on. Anyone can read a published page, so it proves
   nothing about your session. Open it in that browser, and copy its link. Where it starts with
   `www.notion.so`, write `app.notion.com/p/` and the 32-character ID at the end of the link in its
   place. **Send**: the output of `ssoxy --version` and `node --version`, your operating system,
   and your browser and its version.
2. Read the page:

   ```sh
   ssoxy web fetch 'https://app.notion.com/p/<page-id>' --max-length 300
   ```

   **Send**: which it is. *Good*: the answer starts with the page's title and text. *Bad*: only the
   sidebar's words (Search, Home, Inbox, Settings), or an error: send its `code`. Run it again
   after ten seconds and send whether the answer changed.
3. Check that your session reaches Notion's web API through ssoxy, with `curl`. `ssoxy run` reads
   your session only for a host in your `allow` list: `ssoxy allow add app.notion.com`, once, as
   [Configuration](#configuration) says.

   ```sh
   ssoxy run https://app.notion.com --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= -- curl -s --cacert '{ca}' -X POST https://app.notion.com/api/v3/getSpaces -H 'content-type: application/json' -d '{}' -w '\nHTTP %{http_code}\n'
   ```

   **Send**: the `HTTP` number only. `200` is *good*, whatever the JSON says about spaces: Notion
   saw your session. A guest has access to pages and may belong to no space, so a `200` with no
   space in it is expected. `401` means Notion got no session: allow `notion.com` in the extension's
   popup and run it again. `403` with an HTML page is Cloudflare turning the request away. Go on
   only after a `200`.
4. Ask for the page, with the call notion-private-mcp falls back to when its first one fails. Save
   this as `page.json`, with the page's ID in 8-4-4-4-12 form
   (`0a1b2c3d-4e5f-6789-abcd-ef0123456789` for `0a1b2c3d4e5f6789abcdef0123456789`):

   ```json
   {"pageId":"<page-id-with-dashes>","limit":1,"cursor":{"stack":[]},"chunkNumber":0,"verticalColumns":false}
   ```

   Then run it:

   ```sh
   ssoxy run https://app.notion.com --env 'HTTPS_PROXY={proxy}' --env NO_PROXY= --env no_proxy= -- curl -s --cacert '{ca}' -X POST https://app.notion.com/api/v3/loadPageChunk -H 'content-type: application/json' -d '@page.json' -w '\nHTTP %{http_code}\n'
   ```

   **Send**: the `HTTP` number, and whether the page's title appears in the JSON before it (yes or
   no). Not the JSON. `200` and a yes is *good*. `200` and no, with a JSON that holds little more
   than `"recordMap":{"__version__":3}`, is how Notion answers a page your session can't see, or a
   page that doesn't exist: check the ID, then send it as a finding about guest access.
5. To try the MCP server, add the configuration above, and first deny its write tools in your MCP
   host: `create_page`, `append_blocks`, `replace_page_content`, `update_block_text`,
   `delete_blocks` and `sync_markdown_file`, which can copy a local file into a Notion page.
   Restart your MCP host and ask the agent to read the page by its link. **Send**: whether
   `get_page` returned a title, the text of any error, and the version of notion-private-mcp
   (`mise ls` lists it).
