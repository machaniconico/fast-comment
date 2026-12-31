<script>
  import Settings from '../../src/lib/components/Settings.svelte';
  import UserCard from '../../src/lib/UserCard.svelte';
  import { draft } from '../../src/lib/settingsDraft.svelte';
  import { ui } from '../../src/lib/ui.svelte';
  import { settingsCollapse } from '../../src/lib/settingsCollapse.svelte';
  import { listen } from '@tauri-apps/api/event';
  let opened = $state(false);
  let comment = $state(null);
  settingsCollapse.open('settings-mascot');
  settingsCollapse.open('settings-tts');
  listen('comment', ({payload}) => comment=payload);
  async function cancel() {
    await draft.discardDraft();
    opened=false;
  }
</script>
{#if opened}
  <button onclick={() => draft.saveDraft()} disabled={!!draft.busy || !!draft.invalid || !!draft.blocked}>保存</button>
  <button onclick={cancel}>キャンセル</button>
  <Settings />
{:else}
  <button onclick={() => opened=true}>設定</button>
  <label>読み上げ音量
    <input type="range" min="0" max="1" step="0.01" value={draft.masterVolume}
      oninput={e => draft.editVolume(e.currentTarget.valueAsNumber,'header',false)} />
  </label>
  {#if comment}
    <button onclick={() => ui.openUserCard({name:comment.authorName,authorId:comment.authorId,platform:comment.platform})}>{comment.authorName}</button>
  {/if}
  <UserCard />
{/if}
