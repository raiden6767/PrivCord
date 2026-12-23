// Each route is published as its own directory/index.html.
export function locatePath(pathname, pages) {
  const parts = pathname.split('/').filter(Boolean);
  if (parts.at(-1) === 'index.html') parts.pop();
  const last = parts.at(-1);
  const route = pages.includes(last) && last !== 'home' ? last : 'home';
  const rootParts = route === 'home' ? parts : parts.slice(0, -1);
  return { route, root: `/${rootParts.join('/')}${rootParts.length ? '/' : ''}` };
}

export function locateLegacyHash(hash, pages) {
  const h = hash.replace(/^#\/?/, '');
  return h === 'top' ? 'home' : h === 'screens' ? 'server' : pages.includes(h) ? h : null;
}
