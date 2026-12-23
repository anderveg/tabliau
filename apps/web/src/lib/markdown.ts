import { marked } from 'marked';
import TurndownService from 'turndown';
import { parseVideoUrl } from './tiptapMedia';

marked.setOptions({
  gfm: true,
  breaks: true,
});

const turndown = new TurndownService({
  headingStyle: 'atx',
  bulletListMarker: '-',
  codeBlockStyle: 'fenced',
});

turndown.addRule('taskListCheckbox', {
  filter: (node) =>
    node.nodeName === 'INPUT' &&
    (node as HTMLInputElement).getAttribute('type') === 'checkbox',
  replacement: (_content, node) =>
    (node as HTMLInputElement).checked ? '[x] ' : '[ ] ',
});

turndown.addRule('tabliauInlineVideo', {
  filter: (node) =>
    node.nodeName === 'DIV' &&
    (node as HTMLElement).getAttribute('data-tabliau-video') === 'true',
  replacement: (_content, node) => {
    const el = node as HTMLElement;
    const src = el.getAttribute('data-src') ?? '';
    const title = (el.getAttribute('data-title') ?? '').trim() || src;
    const safeTitle = title.replace(/[\r\n]+/g, ' ').replace(/([\\[\]])/g, '\\$1');
    return `\n\n[▶ ${safeTitle}](${src})\n\n`;
  },
});

function escapeAttr(val: string): string {
  return val
    .replace(/&/g, '&amp;')
    .replace(/"/g, '&quot;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;');
}

export function markdownToHtml(md: string): string {
  if (!md.trim()) {
    return '<p></p>';
  }
  const html = marked.parse(md, { async: false }) as string;
  if (typeof DOMParser === 'undefined') return html;

  const doc = new DOMParser().parseFromString(html, 'text/html');
  for (const p of Array.from(doc.body.querySelectorAll('p'))) {
    if (p.children.length !== 1 || p.firstElementChild?.tagName !== 'A') continue;
    const textWithoutAnchor = Array.from(p.childNodes)
      .filter((n) => n.nodeType === Node.TEXT_NODE)
      .map((n) => n.textContent?.trim() ?? '')
      .join('');
    if (textWithoutAnchor) continue;

    const a = p.firstElementChild as HTMLAnchorElement;
    const href = a.getAttribute('href') ?? '';
    const text = (a.textContent ?? '').trim();
    if (!text.startsWith('▶ ')) continue;

    const parsed = parseVideoUrl(href);
    if (!parsed) continue;

    const title = text.slice(2).trim();
    const div = doc.createElement('div');
    div.setAttribute('data-tabliau-video', 'true');
    div.setAttribute('data-src', parsed.canonicalUrl);
    div.setAttribute('data-embed', parsed.embedUrl);
    div.setAttribute('data-provider', parsed.provider);
    div.setAttribute('data-title', title === parsed.canonicalUrl ? '' : title);
    div.innerHTML = `<a href="${escapeAttr(parsed.canonicalUrl)}">${escapeAttr(text)}</a>`;
    p.replaceWith(div);
  }
  return doc.body.innerHTML;
}

export function htmlToMarkdown(html: string): string {
  return turndown.turndown(html).trim();
}
