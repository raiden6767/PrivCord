import { test } from 'node:test';
import assert from 'node:assert/strict';
import { locatePath } from '../src/siteLocation.js';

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
