---
title: API tools
description: "Serve a service's own web API as MCP tools when it has no MCP server an agent can use: one catalog file, your session, and only the fields the file maps."
sidebar:
  order: 11
---

Some services have no MCP server an agent can use: it is limited to a paid plan, or needs an OAuth
client or an admin. Their web apps still work in your browser, and ssoxy holds that session. An
**API tool** is a catalog entry that declares MCP tools for such a service. Each tool is one request
to the web app's own API, made with your session, and a mapping from the answer to named fields.
**Only the mapped fields reach the agent**: a token, an address or an e-mail that the answer holds is
never read, so it can't be repeated.

Built in: [Google Home](/recipes/apis/google-home/), read-only. Why it works this way is in
[ADR 0076](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0076-api-tools.md).

These tools are **unofficial**. They call the API the service's own web app calls, which the service
can change without notice, and every tool's description says so and links the official route when
there is one. Use the official route where you can.

```mermaid
flowchart LR
  A[Agent] -->|"google-home_list_devices"| M[ssoxy web mcp]
  M -->|"request, with the setting"| R[ssoxy request]
  R -->|"your session"| S[The service's web API]
  S -->|"the whole answer"| R
  R --> M
  M -->|"only the mapped fields"| A
```

## Turn one on

1. Allow the host the tools call, as for any site: `ssoxy allow add <host>`. The entry's page says
   which, and in the browser's extension too, if you use it (see [Browsers](/web/browsers/)).
2. Set what the entry asks for, once, in the [config file](/reference/configuration/):
   `{"web": {"settings": {"<entry id>": {"<name>": "…"}}}}`. A tool called without a setting fails as
   `invalid_input`, says which one is missing and where it is found, and the agent asks you. ssoxy reads the
   file at each call: nothing restarts. ssoxy never ships such a value (a key of a web app is the
   service's, and it can rotate).
3. Restart `ssoxy web mcp` (your MCP host does) once after allowing the host: the list of tools is read
   when it starts. An entry's tools are served only when you turned them on: its hosts are in `allow`,
   **and** either every setting its tools need is set in `web.settings`, or you listed the host by its
   own name (`ssoxy allow add <host>`, which step 1 does). A wildcard alone (`*`, or `*.google.com`,
   which the [Calendar recipe](/recipes/apis/gmail-calendar-tasks/) asks for) covers the host but
   serves nothing, so the list your host reads on every turn holds just what you chose, not every
   entry the catalog ships.

The tools are named `<entry id>_<tool>`, so two services never clash. Reads need no confirmation.
`access: write` is not supported yet: a file that asks for it is refused when it loads.

`access: read` is the word of whoever wrote the file: ssoxy can't tell from a request whether it
changes anything (every call of a Google `$rpc` API is a `POST`). So only an entry that ships with
ssoxy tells your MCP host that its tools only read. A tool from a file you added is listed with no
such hint, and your host treats it like any tool that may change things, and may ask before a call.
`ssoxy web catalog add` lists each tool before it saves the file: its method and address as the file
writes it (a `{name}` in it is the agent's choice or one of your settings), what the agent chooses and
where it goes, which of your settings it sends to which host, and the titles and descriptions the agent is
told about the tool, its params, its entry and its settings, with the official route. What a file wrote is
shown with its control and invisible characters spelt out, and an address, a header value or an official
address that holds one, or is over 2048 characters, is refused when the file loads, and so is a tool with
more than 32 params. Read them.

At most four calls run at once, and a result is cut between items at 64 KiB (`more` and a warning say so), so an
agent can't ask for a stream of them or for the whole answer of a big account.

## Write one

It is one `.jsonc` file in the `catalog` folder, installed with `ssoxy web catalog add` like any
[entry](/web/sites/), with no code. Copy [the Google Home one](https://github.com/felipecrs/ssoxy/blob/master/crates/webtools/catalog/google-home.jsonc).

```jsonc
{
  "$schema": "https://ssoxy.felipecrs.com/schema/v0/catalog-entry.json",
  "entries": [{
    "id": "myhome",
    "name": "My Home",
    // The official route, when there is one: said in every tool's description.
    "official": { "url": "https://example.com/mcp", "note": "the vendor's MCP server, a paid plan" },
    // Set by the user once: web.settings.myhome.key
    "settings": { "key": { "title": "The web app's API key", "about": "Network tab: the x-api-key of any request." } },
    "tools": {
      "get_devices": {
        "title": "List the user's devices",
        "params": { "ids": { "title": "Device ids, from list_devices", "type": "list", "max_items": 20 } },
        "request": {
          "url": "https://api.example.com/v1/devices",
          "headers": { "X-Api-Key": "{key}", "Content-Type": "application/json+protobuf" },
          "json": [[]],
          "fill": [{ "at": "/0", "param": "ids", "each": ["{item}"] }]
        },
        "result": {
          "list": "devices",
          "each": "/1/6",
          "fields": { "id": "/0/0", "name": "/3", "state": ["/9", "/10/1"] }
        }
      }
    }
  }]
}
```

| Key | What it does |
|-----|--------------|
| `params` | What the agent gives, by name, each used in the `url`, a header or a `fill` (not `item`, `url` or `site`, which `ssoxy web mcp` reads or logs for every tool): `string`, `integer`, `boolean` or `list` of strings. A value is checked as an action's [param](/web/actions/) is: no control character, line separator or invisible character, within its length. |
| `request.url` | `https` (`http` only to the machine itself). `{name}` takes a param or a setting, percent-encoded, and can't be in the scheme or the host: a value can't send your session elsewhere. |
| `request.headers` | Not `Authorization`, `Cookie`, `Host` or `Content-Length`: your session is the credential. |
| `request.json`, `fill` | The body as a template. `{"at": "/0", "param": "x"}` puts the param at a JSON Pointer ([RFC 6901](https://www.rfc-editor.org/rfc/rfc6901)). The place has to be in the template when this fill is made, after the fills before it (put a `null` there; what is there is replaced). With `each`, a list param adds one element per item to the array at `at`, each a copy of `each` with `"{item}"` replaced. That is how a positional body (`application/json+protobuf`, the array index being the field's number minus one) takes a list. |
| `request.sapisid_origin` | Sign the request as the Google web app at that origin ([ADR 0060](https://github.com/felipecrs/ssoxy/blob/master/docs/adr/0060-sign-requests-as-a-google-web-app.md)). |
| `result.each` | A pointer to the answer's array: one item per element. Leave it out and the whole answer is one item. |
| `result.fields` | The name of each field of an item and where its value is, relative to the element: a pointer, a list of pointers (the first that has a value), or `{"each": pointer, "fields": {…}}` for a list inside the item. A value is a string, a number or a boolean: a pointer that lands on an object or a list gives nothing, and the answer says so. |
| `only` (in a field's list) | Keeps only the elements whose value at the pointer `at` is one of `values`, and leaves the others out. The answer says that some were. A list of what the recipe knows keeps a field it never saw (a camera's stream address, a network's name) from reaching the agent. |
| `result.list`, `result.max` | The name of the list in the answer (default `items`) and how many it keeps (100 by default, 200 at most). |

A tool answers `{"devices": [...], "devices_total": 7, "more": false, "warnings": []}`
([the contract](/reference/for-agents/)). A list the answer lacks gives an empty one with a warning,
and so do items that have none of the mapped fields: an answer whose layout the service changed
does not pass for an empty account.

## Check one

`ssoxy web catalog check` loads pages and does not run API tools: a tool reads your account.

- `ssoxy web catalog add file.jsonc` checks the file before it saves it: a placeholder in a host, a
  `GET` with a body, a `fill` that finds nothing in `json` or an `each` with no `{item}`, a param that
  no address, header or `fill` uses, a misspelt key in a field, a pointer that isn't one, an item that
  could hold over 8192 values, a tool with over 32 params, a param, setting, field, list or header
  name over 64 characters, and a tool name over 52 characters (a host adds `mcp__<server>__` and
  refuses a name over 64) all fail then, with the reason.
- A built-in entry comes with an answer recorded with invented values
  (`crates/webtools/tests/fixtures/api/<entry id>-<tool>.json`), and this repository's tests read it with
  the entry's mapping and fail unless every mapped field is in some item. That is how a change to a
  built-in entry is checked; an entry of your own has no such file.
- To check yours, allow the host, set the settings, and call the tool from your MCP host: a pointer
  that finds nothing, or an answer whose layout is not the one the file expects, comes back as
  `warnings`, not as an empty answer.

Each request is held to the host's [`limits`](/reference/configuration/#limits), so a read-only
host needs the path of a tool that sends a `POST` in its `post`.

The failures are the ones of [the error list](/web/errors/): `invalid_input` (a param, or a missing
setting), `site_not_allowed`, `not_permitted`, `needs_user` (the session expired; sign in), `http_status` (the service
said no: the status is in the error, its words never), and `other`. An error never holds the answer, a
setting's value or a query string. The local log says a tool ran and how it ended; never what it was
given or answered.
