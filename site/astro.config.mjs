// @ts-check
import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import mermaid from 'astro-mermaid';
import starlightLinksValidator from 'starlight-links-validator';
import starlightLlmsTxt from 'starlight-llms-txt';

const repo = 'https://github.com/felipecrs/ssoxy';
const site = 'https://ssoxy.felipecrs.com';

// The token of this site in Cloudflare Web Analytics (Cloudflare dashboard > Analytics & Logs >
// Web Analytics > Add a site). Empty loads nothing. The beacon sets no cookie and keeps nothing in
// the browser; Cloudflare still receives each visit's address, user agent and referrer. ssoxy and
// its extension have no part in it (docs/adr/0086).
const cloudflareAnalyticsToken = '';

// A link preview shows this image: Starlight writes the other Open Graph and Twitter tags. It is
// the same file as docs/social-preview.png, the one to upload at Settings > Social preview.
const previewImage = `${site}/social-preview.png`;
const previewAlt = 'ssoxy: No API token? Your signed-in browser is the credential.';

export default defineConfig({
  site,
  integrations: [
    // Before Starlight, so it sees the mermaid code blocks before Expressive Code does.
    mermaid({ autoTheme: true }),
    starlight({
      title: 'ssoxy',
      description:
        'Run CLIs, MCP servers and scrapers with the session you are already signed in to in your browser.',
      favicon: '/favicon.svg',
      customCss: ['./src/styles/motion.css'],
      logo: { src: './public/favicon.svg' },
      head: [
        { tag: 'meta', attrs: { property: 'og:image', content: previewImage } },
        { tag: 'meta', attrs: { property: 'og:image:width', content: '1280' } },
        { tag: 'meta', attrs: { property: 'og:image:height', content: '640' } },
        { tag: 'meta', attrs: { property: 'og:image:alt', content: previewAlt } },
        { tag: 'meta', attrs: { name: 'twitter:image', content: previewImage } },
        { tag: 'meta', attrs: { name: 'twitter:image:alt', content: previewAlt } },
        ...(cloudflareAnalyticsToken
          ? [
              {
                tag: 'script',
                attrs: {
                  defer: true,
                  src: 'https://static.cloudflareinsights.com/beacon.min.js',
                  'data-cf-beacon': JSON.stringify({ token: cloudflareAnalyticsToken }),
                },
              },
            ]
          : []),
      ],
      social: [
        { icon: 'github', label: 'GitHub', href: repo },
        { icon: 'heart', label: 'Sponsor', href: 'https://github.com/sponsors/felipecrs' },
      ],
      editLink: { baseUrl: `${repo}/edit/master/site/` },
      lastUpdated: true,
      sidebar: [
        { label: 'Why ssoxy', items: [{ autogenerate: { directory: 'why' } }] },
        { label: 'Start here', items: [{ autogenerate: { directory: 'getting-started' } }] },
        { label: 'Guides', items: [{ autogenerate: { directory: 'guides' } }] },
        { label: 'Web tools for agents', items: [{ autogenerate: { directory: 'web' } }] },
        { label: 'Tested tools', link: '/tools/' },
        {
          label: 'Recipes',
          items: [
            { label: 'MCP servers', items: [{ autogenerate: { directory: 'recipes/mcp-servers' } }] },
            { label: 'CLIs', items: [{ autogenerate: { directory: 'recipes/cli' } }] },
            { label: 'REST APIs', items: [{ autogenerate: { directory: 'recipes/apis' } }] },
          ],
        },
        { label: 'Reference', items: [{ autogenerate: { directory: 'reference' } }] },
        {
          label: 'Concepts',
          items: [
            { autogenerate: { directory: 'concepts' } },
            { label: 'Design decisions', link: `${repo}/tree/master/docs/adr` },
          ],
        },
      ],
      plugins: [
        starlightLinksValidator(),
        starlightLlmsTxt({
          projectName: 'ssoxy',
          description:
            'ssoxy runs a local tool (a CLI, an MCP server, a scraper) behind a 127.0.0.1 proxy that attaches the session you are signed in to in your browser, so the tool needs no API token. `ssoxy web` is an MCP server with web search, fetch and shopping tools loaded by your own browser.',
        }),
      ],
    }),
  ],
});
