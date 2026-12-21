// @vitest-environment happy-dom
import { expect, it, vi } from 'vitest';
import { sendNotification } from '@tauri-apps/plugin-notification';
import { notifyIncoming } from './notifications';
const permission = vi.hoisted(()=>vi.fn());
vi.mock('../config',()=>({isTauri:()=>true}));
vi.mock('./settings',()=>({loadSettings:()=>({notificationsEnabled:true,notificationPreviews:true})}));
vi.mock('@tauri-apps/plugin-notification',()=>({isPermissionGranted:permission,requestPermission:vi.fn(),sendNotification:vi.fn()}));

it('does not send a stale desktop toast when focus returns during the permission read', async()=>{
  let finish!: (allowed: boolean)=>void;
  permission.mockReturnValueOnce(new Promise(r=>{finish=r;}));
  vi.spyOn(document,'visibilityState','get').mockReturnValue('visible');
  const focus=vi.spyOn(document,'hasFocus').mockReturnValue(false);
  try {
    const sending=notifyIncoming({messageId:'m1',text:'hello'},'Ann');
    focus.mockReturnValue(true);
    finish(true);
    await sending;
    expect(sendNotification).not.toHaveBeenCalled();
  } finally {vi.restoreAllMocks();}
});
