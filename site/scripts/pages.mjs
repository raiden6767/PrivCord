// After `vite build`: write one HTML file per page (dist/features/index.html, ...) so every page has a real address that
// GitHub Pages serves directly, with its own title, description and canonical link. The app inside is the same bundle.
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';

const PAGES = {
  features: ['Features: PrivCord', 'Direct end-to-end encrypted chats, groups of up to 10, one account on many devices, files and voice notes, and an experimental Bluetooth mesh.'],
  how: ['How it works: PrivCord', 'Install, write down 12 words, add a friend with a QR code or six words, and chat device to device.'],
  architecture: ['Architecture: how PrivCord is built', 'An interactive map of PrivCord: the shared Rust engine, ports and adapters, how a message travels, the crates, the steps taken and the design decisions.'],
  server: ['Run your own PrivCord server', 'Download, set up and connect to your own PrivCord relay on Linux, Windows or macOS.'],
  compare: ['How PrivCord compares', 'PrivCord next to Signal, Session and Briar: accounts, servers, Bluetooth and audits.'],
  changelog: ['Changelog: what changed in PrivCord', 'PrivCord’s update history, newest first, with plain-English explanations.'],
  faq: ['Questions people ask: PrivCord', 'Accounts, servers, offline use, platforms, lost phones, licence and audits.'],
  download: ['Get PrivCord for Android, Windows, and Linux', 'Download PrivCord for Android, Windows, or Linux. Free.'],
  donate: ['Support PrivCord: donate', 'PrivCord is free, with no ads and no tracking. Donate with PayPal if it is useful to you.'],
  about: ['About the maker: PrivCord', 'Who builds PrivCord, where to find them, and how the project is run.'],
};
const dist = new URL('../dist/', import.meta.url);
const index = new URL('index.html', dist);
const favicon = readFileSync(new URL('assets/favicon-32.png', dist)).toString('base64');
const home = readFileSync(index, 'utf8')
  .replace(/<link rel="icon"[^>]*>\r?\n/g, '')
  .replace('</head>', `<link rel="icon" type="image/png" sizes="32x32" href="data:image/png;base64,${favicon}">\n</head>`);
writeFileSync(index, home);

for (const [slug, [title, desc]] of Object.entries(PAGES)) {
  let h = home
    // Keep the FAQ structured data on the page that actually presents those questions.
    .replace(/<script type="application\/ld\+json">([\s\S]*?)<\/script>/, (_, data) => {
      const schema = JSON.parse(data);
      schema['@graph'] = schema['@graph'].filter((entry) => slug === 'faq' || entry['@type'] !== 'FAQPage');
      return '<script type="application/ld+json">' + JSON.stringify(schema) + '</script>';
    })
    // the page lives one folder down, so relative links climb out of it
    .replace(/(\s(?:href|src))="(?!https?:|#|\/|data:|__)([^"]+)"/g, '$1="../$2"')
    // icons by full address: a relative one breaks when the page is opened as /features (no trailing slash) or in a preview
    .replace(/(<link rel="(?:icon|apple-touch-icon)"[^>]*href=")\.\.\/(assets\/[^"]+)"/g, '$1__SITE_URL__/$2"')
    .replace(/<title>[^<]*<\/title>/, `<title>${title}</title>`)
    .replace(/(<meta name="description" content=")[^"]*"/, `$1${desc}"`)
    .replace(/(<meta property="og:title" content=")[^"]*"/, `$1${title}"`)
    .replace(/(<meta property="og:description" content=")[^"]*"/, `$1${desc}"`)
    .replace(/(<link rel="canonical" href=")__SITE_URL__\/"/, `$1__SITE_URL__/${slug}/"`)
    .replace(/(<meta property="og:url" content=")__SITE_URL__\/"/, `$1__SITE_URL__/${slug}/"`)
    .replace(/(<meta name="twitter:title" content=")[^"]*"/, `$1${title}"`)
    .replace(/(<meta name="twitter:description" content=")[^"]*"/, `$1${desc}"`)
    .replace(/<noscript>[\s\S]*?<\/noscript>/, `<noscript><h1>${title}</h1><p>${desc}</p><p><a href="../">PrivCord home</a> · <a href="../features/">Features</a> · <a href="../how/">How it works</a> · <a href="../faq/">FAQ</a> · <a href="../download/">Download</a></p>${slug === 'download' ? '<p><a href="https://github.com/raiden6767/PrivCord/releases/download/Android/PrivCord.apk">Android APK (ARM64)</a> · <a href="https://github.com/raiden6767/PrivCord/releases/download/Windows/PrivCord-setup.exe">Windows installer</a> · <a href="https://github.com/raiden6767/PrivCord/releases/tag/Linux">Linux packages</a></p>' : ''}</noscript>`)
    .replace('</head>', `<script type="application/ld+json">{"@context":"https://schema.org","@type":"BreadcrumbList","itemListElement":[{"@type":"ListItem","position":1,"name":"PrivCord","item":"__SITE_URL__/"},{"@type":"ListItem","position":2,"name":"${title.replace(/"/g, '')}","item":"__SITE_URL__/${slug}/"}]}</script>\n</head>`);
  mkdirSync(new URL(`${slug}/`, dist), { recursive: true });
  writeFileSync(new URL(`${slug}/index.html`, dist), h);
}

mkdirSync(new URL('screens/', dist), { recursive: true });
writeFileSync(new URL('screens/index.html', dist), '<!doctype html><html lang="en"><meta charset="utf-8"><meta http-equiv="refresh" content="0; url=../server/"><title>PrivCord Server</title><p><a href="../server/">Open the Server setup guide</a></p></html>');

const sm = readFileSync(new URL('sitemap.xml', dist), 'utf8');
const extra = Object.keys(PAGES).map((s) => `  <url><loc>__SITE_URL__/${s}/</loc><changefreq>monthly</changefreq><priority>0.7</priority></url>\n`).join('');
writeFileSync(new URL('sitemap.xml', dist), sm.replace('</urlset>', `${extra}</urlset>`));
console.log(`pages: wrote ${Object.keys(PAGES).length} page files and updated the sitemap`);
