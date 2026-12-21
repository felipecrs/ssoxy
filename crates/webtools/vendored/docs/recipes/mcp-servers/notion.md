---
title: "Notion"
description: "Use Notion with an agent: Notion's own MCP server, CLI and tokens first, and ssoxy's way in with your browser's sign-in (ssoxy web, or an unofficial MCP server on Notion's web API) for what those can't do, such as a workspace guest's pages. What was tested, and a live check for guests."
---

Notion has its own routes for tools and agents, and a workspace member should start there. ssoxy
adds one more: it lends your browser's signed-in session to a program, which works for a guest, whom
Notion's own routes refuse, and for anyone who would rather not create a token. On 2026-12-10 the
unofficial MCP server below read and wrote pages with an account that can edit, and read them as a
guest, through ssoxy. Notion's own routes answered `401` to ssoxy's session, as their docs say they
will, so ssoxy lends them nothing. What was tested, and the check a guest can run, are at the end.

## Which route

| You | Use | Notes |
|-----|-----|-------|
| A member | Notion's hosted MCP server, `https://mcp.notion.com/mcp` | Notion's own route: your MCP host signs in with OAuth. ssoxy has no part in it. [Notion's docs](https://developers.notion.com/guides/mcp/get-started-with-mcp) |
| A member, for scripts | The `ntn` CLI, or the official open-source server (`@notionhq/notion-mcp-server`), with a token | They need `ntn login` or an integration token. ssoxy has no part in them either. Notion also calls the open-source server no longer actively maintained |
| A member or a guest, with no token or OAuth | [`ssoxy web fetch`](#read-pages-with-ssoxy-web), or the [unofficial MCP server](#an-mcp-server-on-notions-web-api) | They use your browser's session. The server can also write |
| A guest | The same two | [Notion's routes refuse a guest](#as-a-guest) |

Notion's own routes need an account that can create a token or authorize an app, and they are
Notion's supported way: prefer them where you can use them. I didn't run them with a real token or
login: that needs the account's owner to create one. What ran is in [What was tested](#what-was-tested).

## Allow Notion in the extension

[Set up the extension](/getting-started/extension/) in the browser where you read Notion, then open
`https://app.notion.com`, click the ssoxy icon and allow it. If ssoxy then says the browser has no
cookies for it, log in first; if you are signed in, press the popup's **Also allow `*.notion.com`**
button (or **Allow `*.notion.com` instead**).

Notion is moving its web app from `www.notion.so` to `app.notion.com`: a Notion engineer wrote in
August 2026 that the old domain is being decommissioned
([react-notion-x#710](https://github.com/NotionX/react-notion-x/issues/710)), and a
`www.notion.so` link redirects to `app.notion.com/p/...` when the request carries a browser's
User-Agent, with the workspace and title in front of the ID or without. `curl`'s own User-Agent got
a `200` and no redirect (checked 2026-12-09). Use `app.notion.com` links, or allow both hosts.

## Read pages with ssoxy web

The `fetch` tool of [`ssoxy web`](/web/) loads a page in your browser, signed in as you, and
returns it as Markdown. It needs no token and no API: the page loads as it does when you open it.
Add the server to your MCP host once:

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
[test](#what-was-tested), it read the pages a guest can see and edited the pages an editor can.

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
JSON (read a page's text with `get_block_children`: `get_page` returns the page record), plus
`markdown_to_blocks` and `get_style_documentation`. It has three catches:

- It can write. `create_page`, `append_blocks`, `replace_page_content`, `update_block_text`,
  `delete_blocks` and `sync_markdown_file` change the pages you can edit, and the server has no
  read-only mode. Deny them in your MCP host unless you want an agent to edit your workspace.
  `sync_markdown_file` can copy a local file into a Notion page.
- It has no search. The agent needs a page's link or ID, and walks a page's blocks to read it.
- Its page links point at `www.notion.so`, which redirects.

## As a guest

A Notion guest reads the pages shared with them in the browser, and Notion's own routes refuse them.
Your browser is signed in, though, so [`ssoxy web fetch`](#read-pages-with-ssoxy-web) and the
[MCP server above](#an-mcp-server-on-notions-web-api) work for a guest, with one difference: a guest
who can only comment on a page can read it, and every write tool answers `400 ValidationError`.

| Route | A guest? | Why |
|-------|----------|-----|
| Notion's hosted MCP server, `https://mcp.notion.com/mcp` | No | [Notion's FAQ](https://developers.notion.com/guides/mcp/get-started-with-mcp#faqs): only workspace members can connect, and Notion refuses a guest's authorization |
| The official open-source server (`@notionhq/notion-mcp-server`) and any server that asks for an integration token | No, alone | An [internal connection](https://developers.notion.com/guides/connections-and-tokens/internal-connections) takes a workspace owner, and guests can't own one. An owner could create a token and hand it over |
| A personal access token, and the `ntn` CLI | No | [Notion's docs](https://developers.notion.com/guides/connections-and-tokens/personal-access-tokens#who-can-create-pats): guests and restricted members can't create one or run `ntn login` |

Read on 2026-12-09.

## What was tested

Everything ran on Windows 11, with ssoxy built from master (`0.0.0-development`) and its extension,
and `*.notion.com` allowed in the extension's popup. An answer is the HTTP status of a request
through `ssoxy run`, the output of `ssoxy web fetch`, or a tool's answer over stdio.

**As a guest, 2026-12-09**, in Brave 159.1.101.63, signed in as a guest of someone else's workspace
(Notion's banner on a page said "You're a guest in ...'s Notion"), on a Notion starter page shared
with the guest:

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

**The MCP server, 2026-12-10.** notion-private-mcp 0.2.0 was read first (its one network call is a
`fetch` to the base URL, and its one file read is a Markdown file you name; it has no install
scripts and two dependencies, `@modelcontextprotocol/sdk` and `zod`), installed with
`--ignore-scripts`, and run under `ssoxy run --mcp` with the configuration above, driven over stdio
by a small script.

- In Brave, as the guest (its role on the page was `comment_only`, through an invite), it listed its
  eleven tools. `get_page`, `get_block` and `get_block_children` returned the starter page, with
  `"source": "private_api"`, and `markdown_to_blocks` and `get_style_documentation` answered. ssoxy
  sent 14 of the browser's cookies, `token_v2` among them. The five write tools all answered
  `400 ValidationError`: Notion refused the change, and the page's children afterwards showed
  nothing written.
- In Chrome, signed in to an account that can edit the page, every tool answered. `create_page`
  made a page under the starter page, `append_blocks` and `update_block_text` changed it,
  `replace_page_content` archived its three blocks and wrote one, and `sync_markdown_file` made a
  second page from a local file. `get_block_children` showed the appended text. `delete_blocks`
  then removed both pages, and the starter page's children no longer listed them. They go to
  Notion's trash.

**Notion's own routes, 2026-12-10**, in Brave, each with a placeholder token and the session: the
official open-source server 2.6.1 (`API-get-self` and `API-post-search` over stdio), `ntn` 0.23.36
(`ntn api v1/users/me`) and an `initialize` request to `https://mcp.notion.com/mcp` all answered
`401`. ssoxy sent seven cookies to each host, and `token_v2` was not among them: it isn't set on
`api.notion.com` or `mcp.notion.com`. Without ssoxy, the same server and `ntn` call answered `401
API token is invalid`. The cookies don't stand in for the token or the OAuth login those routes ask
for. `ntn login` was not run: it needs a browser sign-in.

**Before that, 2026-12-09:**

- ssoxy's proxy tests, with a fake site at an `https://` address and a client that uses ssoxy as
  its HTTPS proxy, as the configuration above does: the session goes to the site, the client's own
  `Cookie` header never does, and another site's page goes without the session. The cookie
  selection tests cover which cookies reach which host: a cookie on `.example.com` reaches the
  host and its subdomains, and a host-only cookie reaches only that host.
- A cookie's value stays out of the command's output and environment, ssoxy's output and the
  files ssoxy writes, in an end-to-end run with the real `ssoxy` binary against a fake site.
- Notion's docs and redirects above, read with `curl` and web search, with no account.
  `POST https://mcp.notion.com/mcp` with no login answers `401`, with an OAuth challenge.

Not tested: Notion's own routes with a real integration token or login, a search, a database,
systems other than Windows 11, and browsers other than Brave and Chrome. `token_v2` is among the
cookies ssoxy sent to `app.notion.com`; whether it is set on that host alone or on `notion.com` is
second-hand: [CodexBar's notes](https://github.com/steipete/CodexBar/blob/HEAD/docs/notion.md) say
the web app takes it from `app.notion.com`.

## Live check for a guest account

Steps 2 to 4 ran on 2026-12-09 with a guest account, and step 5 on 2026-12-10, and gave the answers
above. Please run these in the browser and account you read Notion with, and send back the answers
marked **Send**. None of them needs you to send a page's content.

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
   `delete_blocks` and `sync_markdown_file`. Restart your MCP host and ask the agent to read the
   page by its link. **Send**: whether `get_block_children` returned the page's blocks, the text of
   any error, and the version of notion-private-mcp (`mise ls` lists it).
