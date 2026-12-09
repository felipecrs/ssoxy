import { defineCollection } from 'astro:content';
import { glob } from 'astro/loaders';
import { z } from 'astro/zod';
import { docsLoader } from '@astrojs/starlight/loaders';
import { docsSchema } from '@astrojs/starlight/schema';

const date = z.string().regex(/^\d{4}-\d{2}-\d{2}$/, 'a date as YYYY-MM-DD');

// One file per tool in src/content/tools/. A missing or misspelled field fails `pnpm build`, which
// is the check that every entry has what the catalog page shows.
const tool = z
  .object({
    name: z.string().min(1),
    kind: z.enum(['mcp-server', 'cli']),
    // The app the tool talks to: Grafana, Vault, TeamCity.
    app: z.string().min(1),
    status: z.enum(['tested', 'not-working']),
    // One short sentence: what the tool does through ssoxy.
    summary: z.string().min(1),
    project: z.string().url(),
    // What to type to install it once, globally. Several lines run one after another. Left out for
    // a server that the app itself serves.
    install: z.string().optional(),
    // The arguments after `ssoxy`, as an MCP host's `args` or a shell takes them. The tool is
    // called by name, as the install puts it on the PATH.
    ssoxy: z.array(z.string()).optional(),
    // For an MCP server: the host's own `env` for the server, such as a token ssoxy doesn't hold.
    env: z.record(z.string()).optional(),
    // The version and date a person ran it, and how: the ssoxy version, the method, the OS and
    // the app's version.
    tested: z
      .object({
        version: z.string().min(1),
        date,
        ssoxy: z.string().optional(),
        setup: z.string().optional(),
      })
      .optional(),
    notes: z.array(z.string()).default([]),
    // What it can't do, or does with a catch.
    limits: z.array(z.string()).default([]),
    // The longer write-up, a page of the site.
    page: z
      .string()
      .regex(/^\/[a-z0-9/-]+\/(#[a-z0-9-]+)?$/, 'a site path such as /recipes/mcp-servers/grafana/')
      .optional(),
    // For `not-working`: what fails, and what to use instead.
    reason: z.string().optional(),
  })
  .superRefine((tool, ctx) => {
    const need = (field: string, present: unknown) => {
      if (!present) ctx.addIssue({ code: 'custom', path: [field], message: `${tool.status} needs ${field}` });
    };
    if (tool.status === 'tested') {
      need('ssoxy', tool.ssoxy?.length);
      need('tested', tool.tested);
    } else {
      need('reason', tool.reason);
    }
  });

export const collections = {
  docs: defineCollection({ loader: docsLoader(), schema: docsSchema() }),
  tools: defineCollection({ loader: glob({ pattern: '*.json', base: './src/content/tools' }), schema: tool }),
};
