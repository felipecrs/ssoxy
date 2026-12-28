// The `<svg>` that `selector` matches, as a standalone SVG that looks the same outside its page
// (ADR 0097). It runs in ssoxy's own world in the page, so the page's scripts can't change what
// it does. The page's markup is untrusted: the copy is built element by element, never cloned, and
// its elements, its attributes and the functions of its CSS values come from the lists below, so
// what is not listed is not in it.
async (selector, maxElements, fileBytes) => {
    const SVG = 'http://www.w3.org/2000/svg';
    const HTML = 'http://www.w3.org/1999/xhtml';
    const XML = 'http://www.w3.org/XML/1998/namespace';
    const XLINK = 'http://www.w3.org/1999/xlink';
    const words = (s) => new Set(s.split(' '));
    // No script, style sheet or animation (which can set an `href`).
    const KEEP_SVG = words(
        'svg g defs symbol use path rect circle ellipse line polyline polygon text tspan textPath ' +
        'title desc linearGradient radialGradient stop pattern clipPath mask marker image switch a ' +
        'view foreignObject filter feBlend feColorMatrix feComponentTransfer feComposite ' +
        'feConvolveMatrix feDiffuseLighting feDisplacementMap feDistantLight feDropShadow feFlood ' +
        'feFuncA feFuncB feFuncG feFuncR feGaussianBlur feImage feMerge feMergeNode feMorphology ' +
        'feOffset fePointLight feSpecularLighting feSpotLight feTile feTurbulence');
    // HTML inside a `foreignObject`, with no attribute but these: others can load an address.
    const KEEP_HTML = words('div span p br hr b i em strong u s sub sup small code pre ul ol li ' +
        'table caption thead tbody tfoot tr td th h1 h2 h3 h4 h5 h6');
    // Attributes whose value is words, never CSS: kept as they are, on any element.
    const TEXT = /^(class|id|dir|lang|title|colspan|rowspan|role|aria-[a-z]+|systemLanguage|requiredExtensions)$/;
    // What draws an SVG element. `href` has its own rules.
    const SVG_ATTRIBUTES = words(
        'x y z width height cx cy r rx ry fx fy fr x1 y1 x2 y2 d points pathLength dx dy rotate ' +
        'textLength lengthAdjust startOffset method spacing side path viewBox preserveAspectRatio ' +
        'transform transform-origin gradientUnits gradientTransform spreadMethod offset ' +
        'patternUnits patternContentUnits patternTransform clipPathUnits maskUnits ' +
        'maskContentUnits markerUnits markerWidth markerHeight refX refY orient filterUnits ' +
        'primitiveUnits in in2 result stdDeviation type values mode operator k1 k2 k3 k4 ' +
        'tableValues slope intercept amplitude exponent kernelMatrix kernelUnitLength order ' +
        'divisor bias targetX targetY edgeMode preserveAlpha surfaceScale diffuseConstant ' +
        'specularConstant specularExponent azimuth elevation pointsAtX pointsAtY pointsAtZ ' +
        'limitingConeAngle scale xChannelSelector yChannelSelector radius baseFrequency ' +
        'numOctaves seed stitchTiles ' +
        // Properties of CSS written as attributes.
        'alignment-baseline baseline-shift clip clip-path clip-rule color color-interpolation ' +
        'color-interpolation-filters direction display dominant-baseline fill fill-opacity ' +
        'fill-rule filter flood-color flood-opacity font-family font-size font-size-adjust ' +
        'font-stretch font-style font-variant font-weight image-rendering letter-spacing ' +
        'lighting-color marker marker-end marker-mid marker-start mask mask-type opacity ' +
        'overflow paint-order shape-rendering stop-color stop-opacity stroke stroke-dasharray ' +
        'stroke-dashoffset stroke-linecap stroke-linejoin stroke-miterlimit stroke-opacity ' +
        'stroke-width text-anchor text-decoration text-rendering unicode-bidi vector-effect ' +
        'visibility word-spacing writing-mode');
    // The functions a CSS value may use: none of them loads anything. `url()` has its own rules.
    const SAFE = words(
        'rgb rgba hsl hsla hwb lab lch oklab oklch color color-mix light-dark calc min max clamp ' +
        'round mod rem abs sign matrix matrix3d perspective translate translatex translatey ' +
        'translatez translate3d scale scalex scaley scalez scale3d rotate rotatex rotatey ' +
        'rotatez rotate3d skew skewx skewy blur brightness contrast drop-shadow grayscale ' +
        'hue-rotate invert opacity saturate sepia inset circle ellipse polygon path rect xywh ' +
        'linear-gradient radial-gradient conic-gradient repeating-linear-gradient ' +
        'repeating-radial-gradient repeating-conic-gradient var');
    // The computed styles that can change how it looks. `color` is first: others follow it.
    const INHERITED = [...words('color fill fill-opacity fill-rule stroke stroke-width ' +
        'stroke-opacity stroke-linecap stroke-linejoin stroke-miterlimit stroke-dasharray ' +
        'stroke-dashoffset marker-start marker-mid marker-end paint-order clip-rule ' +
        'shape-rendering text-rendering image-rendering color-interpolation ' +
        'color-interpolation-filters font-family font-size font-style font-weight font-stretch ' +
        'font-variant-numeric font-variant-caps font-feature-settings font-variation-settings ' +
        'font-kerning letter-spacing word-spacing text-anchor dominant-baseline visibility ' +
        'writing-mode direction white-space text-transform')];
    const OWN = [...words('opacity display overflow stop-color stop-opacity flood-color ' +
        'flood-opacity lighting-color clip-path mask-image mask-type filter transform ' +
        'transform-origin transform-box text-decoration-line alignment-baseline baseline-shift ' +
        'vector-effect mix-blend-mode unicode-bidi translate rotate scale d x y cx cy r rx ry ' +
        'width height')];
    // HTML has a box too.
    const BOX = [...words('position top left box-sizing margin-top margin-right margin-bottom ' +
        'margin-left padding-top padding-right padding-bottom padding-left border-top-width ' +
        'border-right-width border-bottom-width border-left-width border-top-style ' +
        'border-right-style border-bottom-style border-left-style border-top-color ' +
        'border-right-color border-bottom-color border-left-color border-top-left-radius ' +
        'border-top-right-radius border-bottom-right-radius border-bottom-left-radius ' +
        'background-color text-align line-height vertical-align max-width max-height min-width ' +
        'min-height flex-direction flex-wrap justify-content align-items word-break ' +
        'overflow-wrap text-overflow list-style-type float')];
    const ROOT_OWN = ['opacity', 'filter', 'clip-path', 'mask-image', 'transform', 'rotate', 'scale',
        'mix-blend-mode'];
    const DECLARED = new Set([...INHERITED, ...OWN, ...BOX]);

    const root = document.querySelector(selector);
    if (!root) return null;
    // One limit on every file it fetches, within the browser's limit on this call.
    const signal = AbortSignal.timeout(10000);
    const box = root.getBoundingClientRect();
    if (box.width < 1 || box.height < 1) return null;
    if (root.namespaceURI !== SVG || root.localName !== 'svg') {
        return { not_svg: root.localName, inside: root.getElementsByTagNameNS(SVG, 'svg').length,
            within: !!root.ownerSVGElement };
    }

    let elements = 0;
    let links = 0;
    // What was left out because it is, or could load, something outside the SVG, each once.
    const outside = new Set();
    let count = 0;
    // Each element of the page with its copy, parents first, and whether it came along for a
    // reference from somewhere else in the page.
    const pairs = [];
    const brought = new Set();
    const queue = [];
    const sprites = [];
    const clean = (s) => s.replace(/[^\t\n\r\x20-\uD7FF\uE000-\uFFFD\u{10000}-\u{10FFFF}]/gu, '');
    // The id a reference names, when it is of this page (or of `doc`, a sprite file).
    const here = document.URL.split('#')[0];
    const fragment = (to, doc) => {
        if (to.startsWith('#')) return to.slice(1) || null;
        if (doc !== document) return null;
        try {
            const u = new URL(to, document.baseURI);
            const id = decodeURIComponent(u.hash.slice(1));
            return u.href.split('#')[0] === here && id ? id : null;
        } catch {
            return null;
        }
    };
    const refer = (id, doc) => {
        const t = doc.getElementById(id);
        // Only a part of a drawing: a name can also be that of any part of the page.
        if (!t || t.namespaceURI !== SVG || root.contains(t) || t.contains(root)) return;
        for (const b of brought) if (b.contains(t)) return;
        brought.add(t);
        queue.push([t, doc]);
    };
    // A CSS value whose only addresses are references within the SVG, what they name brought
    // along, and whose functions are all of SAFE; '' for any other. `written` is text as its author
    // typed it, where an escape or a string could hide an address, so it may hold neither.
    const scrub = (value, doc, written) => {
        const ids = [];
        let local = true;
        const url = written ? /url\(\s*(["']?)(#[^"'()\s\\]+)\1\s*\)/gi : /url\((")((?:[^"\\]|\\.)*)"\)/g;
        const rest = value.replace(url, (_, quote, to) => {
            const id = fragment(to.replace(/\\(.)/g, '$1'), doc);
            local &&= id !== null;
            ids.push(id);
            return '\0';
        });
        if (!local || (written && /["'\\]/.test(rest)) ||
            [...rest.matchAll(/([-\w\u0080-\uFFFF]*)\(/g)].some(([, f]) => f && !SAFE.has(f.toLowerCase()))) {
            return '';
        }
        return rest.replace(/\0/g, () => {
            const id = ids.shift();
            refer(id, doc);
            return `url(#${CSS.escape(id)})`;
        });
    };
    // `scrub`, counting what it drops.
    const scrubbed = (value, doc, written) => {
        const kept = scrub(value, doc, written);
        if (value && !kept) outside.add(value);
        return kept;
    };
    const href = (orig, copy, value, doc) => {
        const tag = orig.localName;
        if (tag === 'a') {
            links++;
        } else if ((tag === 'image' || tag === 'feImage') &&
            /^data:image\/(png|jpeg|gif|webp);base64,/i.test(value)) {
            copy.setAttribute('href', value);
        } else if (tag === 'image') {
            outside.add(value);
        } else {
            const id = fragment(value, doc);
            if (id !== null) {
                copy.setAttribute('href', `#${id}`);
                refer(id, doc);
            } else if (tag === 'use' && doc === document) {
                sprites.push([copy, value]);
            } else {
                outside.add(value);
            }
        }
    };
    const copy = (orig, doc, along) => {
        const html = orig.namespaceURI === HTML;
        const keep = html ? KEEP_HTML.has(orig.localName)
            : orig.namespaceURI === SVG && KEEP_SVG.has(orig.localName);
        if (!keep) {
            // What draws nothing is left out without a word.
            if (!/^(style|script|metadata|animate|animateMotion|animateTransform|set)$/.test(orig.localName)) {
                elements++;
            }
            return null;
        }
        if (++count > maxElements) return null;
        const el = document.createElementNS(orig.namespaceURI, orig.localName);
        const live = doc === document ? getComputedStyle(orig) : null;
        for (const a of orig.attributes) {
            const name = a.localName;
            const ns = a.namespaceURI;
            let value = clean(a.value);
            if (name === 'href' && (!ns || ns === XLINK)) {
                href(orig, el, value, doc);
                continue;
            }
            if (ns === XML && (name === 'space' || name === 'lang')) {
                el.setAttributeNS(XML, `xml:${name}`, value);
                continue;
            }
            const text = TEXT.test(name);
            if (ns || !(text || (!html && SVG_ATTRIBUTES.has(name)))) continue;
            // A value with a function or an escape may be read as CSS. A presentation attribute is
            // written as the browser computed it, which spells out its addresses and variables.
            if (!text && /[(\\]/.test(value)) {
                const css = live && name !== 'transform' && CSS.supports(name, 'initial');
                value = scrubbed(css ? live.getPropertyValue(name) : value, doc, !css);
                if (!value) continue;
            }
            el.setAttribute(name, value);
        }
        // What an element brought along declares on itself: its computed style there depends on
        // where it sat, not on where it is used.
        if (along) {
            for (const p of orig.style ?? []) {
                if (!DECLARED.has(p)) continue;
                // As written, so `currentColor` and the like follow where it is used; one that
                // can't be kept so is taken as the browser computed it.
                const written = orig.style.getPropertyValue(p);
                const value = scrub(written, doc, true)
                    || scrubbed(live ? live.getPropertyValue(p) : written, doc, !live);
                if (value) el.style.setProperty(p, value);
            }
        }
        if (live) pairs.push([orig, el, along]);
        for (const c of orig.childNodes) {
            if (c.nodeType === Node.TEXT_NODE || c.nodeType === Node.CDATA_SECTION_NODE) {
                el.append(clean(c.data));
            } else if (c.nodeType === Node.ELEMENT_NODE) {
                const child = copy(c, doc, along);
                if (child) el.append(child);
            }
        }
        return el;
    };

    const clone = copy(root, document, false);
    // `<use href="sprite.svg#id">`: the file, when the page's own origin serves it.
    const files = new Map();
    for (const [el, to] of sprites) {
        try {
            const u = new URL(to, document.baseURI);
            const id = decodeURIComponent(u.hash.slice(1));
            u.hash = '';
            if (u.origin !== location.origin || !id) throw 0;
            if (!files.has(u.href)) {
                const r = await fetch(u.href, { signal });
                if (!r.ok) throw 0;
                files.set(u.href, new DOMParser().parseFromString(await r.text(), 'image/svg+xml'));
            }
            const file = files.get(u.href);
            if (!file.getElementById(id)) throw 0;
            el.setAttribute('href', `#${id}`);
            refer(id, file);
        } catch {
            outside.add(to);
        }
    }
    // The size it has on the page, so that it also scales: `viewBox` keeps its coordinates.
    const own = getComputedStyle(root);
    const size = (v, fallback) => Math.round((parseFloat(v) || fallback) * 100) / 100;
    const width = size(own.width, box.width);
    const height = size(own.height, box.height);
    if (!clone.hasAttribute('viewBox')) clone.setAttribute('viewBox', `0 0 ${width} ${height}`);
    clone.setAttribute('width', width);
    clone.setAttribute('height', height);
    // Where the page put it is not part of it. A turn or a flip is written below, without its move.
    for (const a of ['x', 'y', 'transform']) clone.removeAttribute(a);

    // The copy goes where the page's style sheets don't reach, so it draws as it will alone, and
    // every computed style that differs from the page's is written on it. `light`, as an SVG alone
    // has it: a dark page's default colours would otherwise count as the copy's own.
    // By namespace: in a page that is itself an SVG file, a plain `createElement` makes no HTML.
    const make = (tag) => document.createElementNS(HTML, tag);
    const host = make('div');
    for (const [p, v] of [['all', 'initial'], ['color-scheme', 'light'], ['position', 'fixed'],
        ['left', '-100000px'], ['top', '0']]) {
        host.style.setProperty(p, v, 'important');
    }
    const defs = document.createElementNS(SVG, 'defs');
    clone.prepend(defs);
    let inherited;
    host.attachShadow({ mode: 'closed' }).append(clone);
    document.documentElement.append(host);
    const style = ([orig, el, along]) => {
        const was = getComputedStyle(orig);
        const is = getComputedStyle(el);
        const outer = along && orig.parentElement ? getComputedStyle(orig.parentElement) : null;
        const html = orig.namespaceURI === HTML;
        const props = el === clone ? [...inherited, ...ROOT_OWN]
            : html ? [...inherited, ...OWN, ...BOX] : [...inherited, ...OWN];
        for (const p of props) {
            let v = was.getPropertyValue(p);
            if (el === clone && p === 'transform' && v !== 'none') {
                const m = new DOMMatrix(v);
                m.m41 = m.m42 = m.m43 = 0;
                v = m.isIdentity ? 'none' : m.toString();
            }
            if (v === is.getPropertyValue(p)) continue;
            // With no transform its origin means nothing, and follows the size of the box.
            if (p === 'transform-origin' && `${was.transform}${was.translate}${was.rotate}${was.scale}`
                === 'nonenonenonenone') continue;
            if (outer && inherited.includes(p) && v === outer.getPropertyValue(p)) continue;
            const value = scrubbed(v, document);
            if (value) el.style.setProperty(p, value);
        }
    };
    try {
        // A style can name an element from elsewhere (a gradient), which then comes along too.
        for (let brings = 0, styled = 0; brings < queue.length || styled < pairs.length;) {
            for (; brings < queue.length; brings++) {
                const [t, doc] = queue[brings];
                const c = copy(t, doc, true);
                if (c) defs.append(c);
            }
            // Known once what the SVG names is in it: text there counts too.
            inherited ??= clone.querySelector('text, foreignObject') ? INHERITED
                : INHERITED.filter((p) => !/^(font|letter|word|text-(anchor|transform)|dominant|writing|direction|white)/.test(p));
            for (; styled < pairs.length; styled++) style(pairs[styled]);
        }
    } finally {
        host.remove();
    }
    if (!defs.firstChild) defs.remove();
    if (count > maxElements) return { too_many: count };

    // What is behind it on the page, as one colour: its backgrounds over the canvas of the page's
    // colour scheme.
    const paint = Object.assign(make('canvas'), { width: 1, height: 1 }).getContext('2d');
    const probe = document.documentElement.appendChild(make('span'));
    probe.style.color = 'Canvas';
    const layers = [];
    for (let e = root; e; e = e.parentElement) layers.unshift(getComputedStyle(e).backgroundColor);
    layers.unshift(getComputedStyle(probe).color);
    probe.remove();
    for (const colour of layers) {
        paint.fillStyle = colour;
        paint.fillRect(0, 0, 1, 1);
    }
    const [r, g, b] = paint.getImageData(0, 0, 1, 1).data;
    if (r + g + b < 765) {
        // The root's opacity would fade the colour behind it too.
        if (parseFloat(own.opacity) < 1) {
            const group = document.createElementNS(SVG, 'g');
            group.setAttribute('opacity', own.opacity);
            group.append(...clone.childNodes);
            clone.append(group);
            clone.removeAttribute('opacity');
            clone.style.removeProperty('opacity');
        }
        clone.style.setProperty('background-color', `rgb(${r}, ${g}, ${b})`);
    }

    // Text in a font the page brought (`@font-face`): its file goes into a file of at most
    // `fileBytes`, and otherwise (or with 0) the text keeps the width it has, in whatever font the
    // viewer falls back to.
    const unquote = (f) => f.trim().replace(/^["']|["']$/g, '');
    const web = new Set([...document.fonts].filter((f) => f.status === 'loaded')
        .map((f) => unquote(f.family).toLowerCase()));
    const texts = [];
    for (const [orig, el] of pairs) {
        const chars = [...orig.childNodes].filter((c) => c.nodeType === Node.TEXT_NODE)
            .map((c) => c.data).join('').trim();
        if (!chars) continue;
        const is = getComputedStyle(orig);
        const family = is.fontFamily.split(',').map(unquote).find((f) => web.has(f.toLowerCase()));
        if (family) {
            texts.push({ orig, el, family, chars, weight: parseFloat(is.fontWeight),
                italic: is.fontStyle !== 'normal' });
        }
    }
    const missing = new Set(texts.map((t) => t.family));
    const room = fileBytes && texts.length ? fileBytes - new XMLSerializer().serializeToString(clone).length : 0;
    if (room > 0) {
        const faces = [];
        const scan = async (rules, base) => {
            for (const rule of rules) {
                if (rule instanceof CSSFontFaceRule) faces.push([rule.style, base]);
                else if (rule.styleSheet) await read(rule.styleSheet, rule.styleSheet.href ?? base);
                else if (rule.cssRules) await scan(rule.cssRules, base);
            }
        };
        // A style sheet of another origin doesn't give its rules: its text is fetched and parsed.
        const read = async (sheet, base) => {
            let rules;
            try {
                rules = sheet.cssRules;
            } catch {
                try {
                    const parsed = new CSSStyleSheet();
                    parsed.replaceSync(await (await fetch(sheet.href, { signal })).text());
                    rules = parsed.cssRules;
                } catch {
                    return;
                }
            }
            await scan(rules, base);
        };
        for (const s of [...document.styleSheets, ...document.adoptedStyleSheets]) {
            await read(s, s.href || document.baseURI);
        }
        // The weights a face is for, and how far `weight` is from them.
        const far = (face, weight) => {
            const [low, high = low] = (face.getPropertyValue('font-weight') || '400')
                .replace('normal', '400').replace('bold', '700').split(' ').map(Number);
            return weight < low ? low - weight : weight > high ? weight - high : 0;
        };
        const covers = (face, chars) => {
            const ranges = [...face.getPropertyValue('unicode-range').matchAll(/U\+([\dA-F?]+)(?:-([\dA-F]+))?/gi)]
                .map(([, a, b]) => [parseInt(a.replaceAll('?', '0'), 16), parseInt(b ?? a.replaceAll('?', 'F'), 16)]);
            return !ranges.length || [...chars].some((c) => {
                const at = c.codePointAt(0);
                return ranges.some(([low, high]) => at >= low && at <= high);
            });
        };
        const wanted = new Map();
        for (const t of texts) {
            let of = faces.filter(([f]) => unquote(f.getPropertyValue('font-family')).toLowerCase()
                === t.family.toLowerCase());
            const slanted = of.filter(([f]) => /italic|oblique/.test(f.getPropertyValue('font-style')) === t.italic);
            if (slanted.length) of = slanted;
            const nearest = Math.min(...of.map(([f]) => far(f, t.weight)));
            for (const [f, base] of of) {
                if (far(f, t.weight) === nearest && covers(f, t.chars)) {
                    if (!wanted.has(f)) wanted.set(f, { base, family: t.family });
                }
            }
        }
        let css = '';
        const lacking = new Set();
        for (const [face, { base, family }] of wanted) {
            const sources = [...face.getPropertyValue('src').matchAll(/url\("([^"]+)"\)(?: format\("?([\w-]+))?/g)];
            const [, to] = sources.find((m) => m[2] === 'woff2') ?? sources[0] ?? [];
            try {
                const r = await fetch(new URL(to, base), { signal });
                if (!to || !r.ok) throw 0;
                const bytes = new Uint8Array(await r.arrayBuffer());
                if (css.length + (bytes.length * 4) / 3 > room) throw 0;
                let binary = '';
                for (let i = 0; i < bytes.length; i += 32768) {
                    binary += String.fromCharCode(...bytes.subarray(i, i + 32768));
                }
                const same = ['font-weight', 'font-style', 'font-stretch', 'unicode-range']
                    .map((p) => [p, face.getPropertyValue(p)])
                    .filter(([, v]) => v && /^[\w\s,+?.%-]+$/.test(v))
                    .map(([p, v]) => `${p}:${v};`).join('');
                // What the file is, by its first bytes.
                const type = { wOF2: 'woff2', wOFF: 'woff', OTTO: 'otf', '\x00\x01\x00\x00': 'ttf',
                    true: 'ttf', ttcf: 'ttf' }[binary.slice(0, 4)];
                // Anything else is not a font, and may be some other page of the site.
                if (!type) throw 0;
                css += `@font-face{font-family:"${family.replace(/["\\<>\x00-\x1f]/g, '')}";${same}` +
                    `src:url(data:font/${type};base64,${btoa(binary)})}`;
            } catch {
                lacking.add(family);
            }
        }
        for (const { family } of wanted.values()) {
            if (!lacking.has(family)) missing.delete(family);
        }
        if (css) {
            const sheet = document.createElementNS(SVG, 'style');
            sheet.textContent = css;
            clone.prepend(sheet);
        }
    }
    for (const { orig, el, family } of texts) {
        if (missing.has(family) && !el.firstElementChild && orig.getComputedTextLength) {
            const length = size(orig.getComputedTextLength(), 0);
            if (length) {
                el.setAttribute('textLength', length);
                el.setAttribute('lengthAdjust', 'spacingAndGlyphs');
            }
        }
    }

    return { svg: new XMLSerializer().serializeToString(clone), width, height, elements, links,
        outside: outside.size, fonts_missing: [...missing] };
}
