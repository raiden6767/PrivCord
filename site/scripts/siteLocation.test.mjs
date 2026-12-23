import { test } from 'node:test';
import assert from 'node:assert/strict';
import { locatePath, locateLegacyHash } from '../src/siteLocation.js';

test('root and project Pages URLs agree with their explicit index files', () => {
  const pages = ['home', 'features'];
  for (const prefix of ['', '/PrivCord']) {
    const root = prefix + '/';
    for (const suffix of ['', 'index.html']) {
      assert.deepEqual(locatePath(root + suffix, pages), { route: 'home', root });
      assert.deepEqual(locatePath(root + 'features/' + suffix, pages), { route: 'features', root });
    }
  }
});

test('legacy hashes resolve only actual pages and intentional aliases', () => {
  const pages = ['home', 'faq', 'server'];
  assert.equal(locateLegacyHash('#faq', pages), 'faq');
  assert.equal(locateLegacyHash('#/faq', pages), 'faq');
  assert.equal(locateLegacyHash('#top', pages), 'home');
  assert.equal(locateLegacyHash('#screens', pages), 'server');
  for (const value of ['#toString', '#constructor', '#__proto__', '#missing', '']) {
    assert.equal(locateLegacyHash(value, pages), null);
  }
});
