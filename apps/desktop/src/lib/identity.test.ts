import { describe, expect, it, vi } from 'vitest';
import { deriveIdentityFromPhrase, uidFromKeys } from '@duochat/protocol';

// A computer linked to an account on another device: nothing in the secure store.
vi.mock('./secureStore', () => ({ secretGet: async () => null, secretSet: async () => undefined }));

import { phraseIsOtherAccount } from './identity';

const PHRASE = 'abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon abandon about';

describe('phraseIsOtherAccount on a linked computer', () => {
  it('compares with the account the engine runs as', async () => {
    const d = await deriveIdentityFromPhrase(PHRASE, '');
    const own = await uidFromKeys(d.identity.signKey.pubJwk, d.identity.dhKey.pubJwk);
    expect(await phraseIsOtherAccount(PHRASE, '', 'f'.repeat(64))).toBe(true);
    expect(await phraseIsOtherAccount(PHRASE, '', own)).toBe(false);
    expect(await phraseIsOtherAccount(PHRASE, '', null)).toBe(false);
  });
});
