<script lang="ts">
  /**
   * 本机设置。切换来源时只保存导入偏好，下次打开预览才读取 Agent 配置。
   * 保存失败保留用户选择并提供重试，避免把未保存的值显示为已生效。
   */
  import { onMount } from 'svelte';
  import PageHead from '../lib/components/PageHead.svelte';
  import Button from '../lib/components/Button.svelte';
  import ClaudeCodex from './ClaudeCodex.svelte';
  import { providerImportSettings, setProviderImportPreference } from '../lib/ipc';
  import type { ProviderImportSettings } from '../lib/types';

  // 首次打开专属设置时才读取 Agent 配置。切换分区时保留已加载的状态和保存结果。
  let showAgents = $state(false);
  let agentsLoaded = $state(false);
  let settings = $state<ProviderImportSettings | null>(null);
  let choice = $state('');
  let busy = $state(false);
  let error = $state('');
  let saved = $state(false);

  /** 进入页面或重试时读取已保存的偏好和后端支持的来源。 */
  async function load() {
    busy = true;
    error = '';
    try {
      settings = await providerImportSettings();
      choice = settings.preferredAgent;
    } catch (e) {
      error = `读取失败，${e instanceof Error ? e.message : String(e)}`;
    } finally {
      busy = false;
    }
  }

  /** 保存当前选择，只有后端成功写入后才更新已生效的标识。 */
  async function save() {
    if (!settings || busy) return;
    busy = true;
    saved = false;
    error = '';
    try {
      await setProviderImportPreference(choice);
      settings.preferredAgent = choice;
      saved = true;
    } catch (e) {
      error = `保存失败，${e instanceof Error ? e.message : String(e)}`;
    } finally {
      busy = false;
    }
  }

  onMount(() => { void load(); });
</script>

<PageHead title="设置" />
<div class="mb-5 flex max-w-3xl gap-6 border-b border-[var(--color-border)]" role="group" aria-label="设置分类">
  <button class="category" type="button" id="import-heading" aria-controls="model-import"
    aria-pressed={!showAgents} onclick={() => showAgents = false}>Provider 模型参数导入</button>
  <button class="category" type="button" id="agents-heading" aria-controls="agent-settings"
    aria-pressed={showAgents} onclick={() => { agentsLoaded = true; showAgents = true; }}>Claude & Codex</button>
</div>
<section id="model-import" hidden={showAgents} class="max-w-3xl text-[var(--color-text)]" aria-labelledby="import-heading">
  <div class="rounded-[var(--radius-lg)] border border-[var(--color-border)]">
    {#if settings}
      <div class="flex flex-wrap items-center justify-between gap-4 p-5">
        <div class="min-w-0 flex-1 basis-64">
          <label for="preferred-agent" class="text-sm font-medium">优先读取的 Agent</label>
          <p id="source-scope" class="mt-1 text-[13px] leading-5 text-[var(--color-text-muted)]">
            适用于所有 Provider 的输入类型、输出类型、上下文长度和最大输出长度。
          </p>
        </div>
        <select id="preferred-agent" class="field-control w-full sm:w-56" aria-describedby="source-scope"
          disabled={busy} value={choice}
          onchange={e => { choice = e.currentTarget.value; void save(); }}>
          <option value="">不指定，遇到冲突手动选择</option>
          {#if choice && !settings.agents.some(([id]) => id === choice)}
            <option value={choice} disabled>{choice}（不可用）</option>
          {/if}
          {#each settings.agents as [id, name]}
            <option value={id}>{name}</option>
          {/each}
        </select>
      </div>
      <div class="border-t border-[var(--color-border)] px-5 py-4 text-[13px] leading-6 text-[var(--color-text-muted)]">
        <p>点击「从 Agent 配置导入」时，预览会逐项优先选用该 Agent 提供的参数。</p>
        <p>缺少的参数会从其他 Agent 补充。若有多个不同值，由你选择。</p>
        <p>覆盖主库已有值仍需手动选择。密钥和协议不受此设置影响。</p>
      </div>
    {:else if busy}
      <p class="p-5 text-sm" role="status">正在读取设置…</p>
    {/if}
    {#if error}
      <div class="flex flex-wrap items-center gap-2 px-5 py-3 text-sm text-[var(--color-danger)]" role="alert">
        {error}
        <Button size="sm" onclick={settings ? save : load}>重试</Button>
      </div>
    {/if}
  </div>
  <p class="mt-3 text-xs text-[var(--color-text-muted)]" role="status">
    {#if settings && busy}正在保存…
    {:else if saved}已保存，下次导入时生效。
    {:else if settings && !error}更改后自动保存，不会立即修改主库。{/if}
  </p>
</section>

<section id="agent-settings" hidden={!showAgents} class="max-w-3xl" aria-labelledby="agents-heading">
  {#if agentsLoaded}
    <ClaudeCodex />
  {/if}
</section>

<style>
  .category {
    margin-bottom: -1px;
    padding-bottom: 10px;
    border-bottom: 2px solid transparent;
    color: var(--color-text-muted);
    font-size: 14px;
    font-weight: 500;
  }
  .category:hover, .category[aria-pressed='true'] {
    color: var(--color-text);
  }
  .category[aria-pressed='true'] {
    border-color: currentColor;
  }
</style>
