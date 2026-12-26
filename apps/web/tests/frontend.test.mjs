import assert from 'node:assert/strict';
import test from 'node:test';

import { generateBlockId, generateEdgeId, isSafeCredentialUrl } from '../src/lib/api.ts';
import { suggestedExportFilename } from '../src/lib/exportImport.ts';
import { isSafeHref, parseVideoUrl } from '../src/lib/tiptapMedia.ts';

test('generateBlockId et generateEdgeId produisent des identifiants uniques préfixés', () => {
  const b1 = generateBlockId();
  const b2 = generateBlockId();
  const e1 = generateEdgeId();
  const e2 = generateEdgeId();

  assert.match(b1, /^b_[0-9A-Z]{10}$/);
  assert.notEqual(b1, b2);
  assert.match(e1, /^e_[0-9A-Z]{10}$/);
  assert.notEqual(e1, e2);
});

test('isSafeHref et parseVideoUrl valident les URL sûres et bloquent les schémas dangereux', () => {
  assert.equal(isSafeHref('https://tabliau.example.org/doc'), true);
  assert.equal(isSafeHref('http://localhost:3030'), true);
  assert.equal(isSafeHref('mailto:test@example.org'), true);
  assert.equal(isSafeHref('javascript:alert(1)'), false);
  assert.equal(isSafeHref('data:text/html,<script>'), false);

  const yt = parseVideoUrl('https://www.youtube.com/watch?v=dQw4w9WgXcQ');
  assert.equal(yt?.provider, 'youtube');
  assert.equal(yt?.embedUrl, 'https://www.youtube-nocookie.com/embed/dQw4w9WgXcQ?autoplay=1&rel=0');

  const ytb = parseVideoUrl('https://youtu.be/dQw4w9WgXcQ');
  assert.equal(ytb?.provider, 'youtube');

  const vimeo = parseVideoUrl('https://vimeo.com/12345678');
  assert.equal(vimeo?.provider, 'vimeo');
  assert.equal(vimeo?.embedUrl, 'https://player.vimeo.com/video/12345678?autoplay=1&dnt=1');

  const dm = parseVideoUrl('https://dai.ly/x8abcde');
  assert.equal(dm?.provider, 'dailymotion');

  const pt = parseVideoUrl('https://video.example.org/w/abcd1234');
  assert.equal(pt?.provider, 'peertube');

  assert.equal(parseVideoUrl('ftp://example.org/video.mp4'), null);
});

test('suggestedExportFilename génère un nom de fichier ZIP propre et daté', () => {
  assert.equal(
    suggestedExportFilename(['Travail & Études'], '2026-12-26'),
    'travail-etudes-2026-12-26.zip',
  );
  assert.equal(
    suggestedExportFilename(['carnet-1', 'carnet-2'], '2026-12-26'),
    'tabliau-export-2026-12-26.zip',
  );
});

test('isSafeCredentialUrl autorise HTTPS et LAN privé mais bloque HTTP public et userinfo', () => {
  assert.equal(isSafeCredentialUrl('https://notes.example.org'), true);
  assert.equal(isSafeCredentialUrl('http://127.0.0.1:3030'), true);
  assert.equal(isSafeCredentialUrl('http://192.168.1.42:3030'), true);
  assert.equal(isSafeCredentialUrl('http://notes.example.org'), false);
  assert.equal(isSafeCredentialUrl('https://user:pass@notes.example.org'), false);
  assert.equal(isSafeCredentialUrl('/api/login'), false);
});
