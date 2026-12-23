import { Mark, mergeAttributes, Node } from '@tiptap/core';

export interface ParsedInlineVideo {
  provider: string;
  embedUrl: string;
  canonicalUrl: string;
}

export function isSafeHref(raw: string): boolean {
  try {
    const u = new URL(raw.trim());
    return u.protocol === 'http:' || u.protocol === 'https:' || u.protocol === 'mailto:';
  } catch {
    return false;
  }
}

function isValidVideoId(id: string): boolean {
  return id.length > 0 && id.length <= 64 && /^[a-zA-Z0-9_-]+$/.test(id);
}

export function parseVideoUrl(rawUrl: string): ParsedInlineVideo | null {
  let u: URL;
  try {
    u = new URL(rawUrl.trim());
  } catch {
    return null;
  }
  if (u.protocol !== 'http:' && u.protocol !== 'https:') return null;

  const host = u.hostname.toLowerCase();
  const segments = u.pathname.split('/').filter(Boolean);

  if (host === 'youtu.be' && segments[0] && isValidVideoId(segments[0])) {
    const id = segments[0];
    return {
      provider: 'youtube',
      canonicalUrl: `https://www.youtube.com/watch?v=${id}`,
      embedUrl: `https://www.youtube-nocookie.com/embed/${id}?autoplay=1&rel=0`,
    };
  }

  if (
    host === 'youtube.com' ||
    host.endsWith('.youtube.com') ||
    host === 'youtube-nocookie.com' ||
    host.endsWith('.youtube-nocookie.com')
  ) {
    const v = u.pathname === '/watch' ? u.searchParams.get('v') : null;
    if (v && isValidVideoId(v)) {
      return {
        provider: 'youtube',
        canonicalUrl: `https://www.youtube.com/watch?v=${v}`,
        embedUrl: `https://www.youtube-nocookie.com/embed/${v}?autoplay=1&rel=0`,
      };
    }
    if (segments.length >= 2 && ['shorts', 'embed', 'live'].includes(segments[0]) && isValidVideoId(segments[1])) {
      const id = segments[1];
      return {
        provider: 'youtube',
        canonicalUrl: `https://www.youtube.com/watch?v=${id}`,
        embedUrl: `https://www.youtube-nocookie.com/embed/${id}?autoplay=1&rel=0`,
      };
    }
  }

  if ((host === 'vimeo.com' || host === 'www.vimeo.com') && segments.length > 0) {
    const last = segments[segments.length - 1];
    if (/^\d+$/.test(last)) {
      return {
        provider: 'vimeo',
        canonicalUrl: `https://vimeo.com/${last}`,
        embedUrl: `https://player.vimeo.com/video/${last}?autoplay=1&dnt=1`,
      };
    }
  }

  if (host === 'player.vimeo.com' && segments[0] === 'video' && segments[1] && /^\d+$/.test(segments[1])) {
    return {
      provider: 'vimeo',
      canonicalUrl: `https://vimeo.com/${segments[1]}`,
      embedUrl: `https://player.vimeo.com/video/${segments[1]}?autoplay=1&dnt=1`,
    };
  }

  if (host === 'dai.ly' && segments[0] && isValidVideoId(segments[0])) {
    return {
      provider: 'dailymotion',
      canonicalUrl: `https://www.dailymotion.com/video/${segments[0]}`,
      embedUrl: `https://geo.dailymotion.com/player.html?video=${segments[0]}`,
    };
  }

  if ((host === 'dailymotion.com' || host.endsWith('.dailymotion.com')) && segments[0] === 'video' && segments[1] && isValidVideoId(segments[1])) {
    return {
      provider: 'dailymotion',
      canonicalUrl: `https://www.dailymotion.com/video/${segments[1]}`,
      embedUrl: `https://geo.dailymotion.com/player.html?video=${segments[1]}`,
    };
  }

  if (u.protocol === 'https:' && !/^\d{1,3}(\.\d{1,3}){3}$/.test(host)) {
    let ptId: string | null = null;
    if (segments.length === 2 && segments[0] === 'w') ptId = segments[1];
    else if (segments.length === 3 && segments[0] === 'videos' && (segments[1] === 'watch' || segments[1] === 'embed')) {
      ptId = segments[2];
    }
    if (ptId && isValidVideoId(ptId)) {
      return {
        provider: 'peertube',
        canonicalUrl: `${u.origin}/w/${ptId}`,
        embedUrl: `${u.origin}/videos/embed/${ptId}?autoplay=1`,
      };
    }
  }

  const lowerPath = u.pathname.toLowerCase();
  if (lowerPath.endsWith('.mp4') || lowerPath.endsWith('.webm') || lowerPath.endsWith('.ogv')) {
    return {
      provider: 'direct',
      canonicalUrl: u.toString(),
      embedUrl: u.toString(),
    };
  }

  return null;
}

export const TabliauLink = Mark.create({
  name: 'link',
  inclusive: false,

  addAttributes() {
    return {
      href: {
        default: null,
      },
    };
  },

  parseHTML() {
    return [
      {
        tag: 'a[href]',
        getAttrs: (node) => {
          const href = (node as HTMLElement).getAttribute('href') ?? '';
          return isSafeHref(href) ? { href } : false;
        },
      },
    ];
  },

  renderHTML({ HTMLAttributes }) {
    const href = String(HTMLAttributes.href ?? '');
    return [
      'a',
      mergeAttributes(HTMLAttributes, {
        href: isSafeHref(href) ? href : '#',
        target: '_blank',
        rel: 'noopener noreferrer',
        class: 'tabliau-inline-link',
      }),
      0,
    ];
  },
});

export const TabliauVideo = Node.create({
  name: 'tabliauVideo',
  group: 'block',
  atom: true,
  draggable: false,

  addAttributes() {
    return {
      src: { default: '' },
      embedUrl: { default: '' },
      provider: { default: 'video' },
      title: { default: '' },
    };
  },

  parseHTML() {
    return [
      {
        tag: 'div[data-tabliau-video="true"]',
        getAttrs: (node) => {
          const el = node as HTMLElement;
          return {
            src: el.getAttribute('data-src') ?? '',
            embedUrl: el.getAttribute('data-embed') ?? '',
            provider: el.getAttribute('data-provider') ?? 'video',
            title: el.getAttribute('data-title') ?? '',
          };
        },
      },
    ];
  },

  renderHTML({ HTMLAttributes }) {
    const src = String(HTMLAttributes.src ?? '');
    const embed = String(HTMLAttributes.embedUrl ?? '');
    const provider = String(HTMLAttributes.provider ?? 'video');
    const title = String(HTMLAttributes.title ?? '');
    return [
      'div',
      {
        'data-tabliau-video': 'true',
        'data-src': src,
        'data-embed': embed,
        'data-provider': provider,
        'data-title': title,
      },
      ['a', { href: isSafeHref(src) ? src : '#' }, `▶ ${title || src}`],
    ];
  },

  addNodeView() {
    return ({ node, getPos, editor }) => {
      const dom = document.createElement('div');
      dom.className = 'tabliau-inline-video';
      dom.contentEditable = 'false';

      const src = String(node.attrs.src ?? '');
      const embedUrl = String(node.attrs.embedUrl ?? '');
      const provider = String(node.attrs.provider ?? 'video');
      const title = String(node.attrs.title ?? '');

      const head = document.createElement('div');
      head.className = 'viv-head';

      const badge = document.createElement('span');
      badge.className = 'viv-badge';
      badge.textContent = `▶ ${provider}`;

      const link = document.createElement('a');
      link.className = 'viv-link';
      link.href = isSafeHref(src) ? src : '#';
      link.target = '_blank';
      link.rel = 'noopener noreferrer';
      link.textContent = title || src;

      const toggleBtn = document.createElement('button');
      toggleBtn.type = 'button';
      toggleBtn.className = 'viv-btn';
      toggleBtn.textContent = 'Lire';

      const delBtn = document.createElement('button');
      delBtn.type = 'button';
      delBtn.className = 'viv-btn viv-del';
      delBtn.setAttribute('aria-label', 'Supprimer la vidéo');
      delBtn.textContent = '×';

      head.append(badge, link, toggleBtn, delBtn);
      dom.append(head);

      let stage: HTMLDivElement | null = null;
      let playing = false;

      const stopPlayer = () => {
        if (stage) {
          stage.remove();
          stage = null;
        }
        playing = false;
        toggleBtn.textContent = 'Lire';
      };

      toggleBtn.addEventListener('click', (e) => {
        e.preventDefault();
        e.stopPropagation();
        if (playing) {
          stopPlayer();
          return;
        }
        if (typeof navigator !== 'undefined' && navigator.onLine === false) {
          toggleBtn.textContent = 'Hors-ligne';
          setTimeout(() => {
            if (!playing) toggleBtn.textContent = 'Lire';
          }, 2000);
          return;
        }
        if (!embedUrl || !isSafeHref(embedUrl)) return;

        stage = document.createElement('div');
        stage.className = 'viv-stage';
        if (provider === 'direct') {
          const video = document.createElement('video');
          video.src = embedUrl;
          video.controls = true;
          video.preload = 'metadata';
          stage.append(video);
        } else {
          const iframe = document.createElement('iframe');
          iframe.src = embedUrl;
          iframe.title = title || 'Lecteur vidéo Tabliau';
          iframe.allow =
            'accelerometer; autoplay; clipboard-write; encrypted-media; gyroscope; picture-in-picture; web-share';
          iframe.allowFullscreen = true;
          iframe.referrerPolicy = 'strict-origin-when-cross-origin';
          iframe.setAttribute(
            'sandbox',
            'allow-scripts allow-same-origin allow-presentation allow-popups',
          );
          stage.append(iframe);
        }
        dom.append(stage);
        playing = true;
        toggleBtn.textContent = 'Fermer';
      });

      delBtn.addEventListener('click', (e) => {
        e.preventDefault();
        e.stopPropagation();
        const pos = typeof getPos === 'function' ? getPos() : undefined;
        if (typeof pos === 'number') {
          editor
            .chain()
            .focus()
            .deleteRange({ from: pos, to: pos + node.nodeSize })
            .run();
        }
      });

      return {
        dom,
        stopEvent: (event) => dom.contains(event.target as globalThis.Node),
        destroy: () => stopPlayer(),
      };
    };
  },
});
