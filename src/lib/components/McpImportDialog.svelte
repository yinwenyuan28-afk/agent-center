<script lang="ts">
  /**
   * 从各 agent 现有配置导入 MCP server 的预览弹窗。
   *
   * 打开时先只读扫描，列出确认后将写入母版的同步结果：
   * 新增、连接配置更新、分配加入、失效分配移除和冲突；
   * 只有点击「确认导入」才会提交预览版本写盘，取消、关闭或按 Esc 都不写入。
   */
  import { onMount } from 'svelte';
  import Button from './Button.svelte';
  import { applyMcpImport, previewMcpImport } from '../ipc';
  import type { McpImportPreview } from '../types';

  let { onClose }: { onClose: (output?: string) => void } = $props();
  let dialog: HTMLDialogElement;
  let preview = $state<McpImportPreview | null>(null);
  let scanning = $state(false);
  let applying = $state(false);
  let error = $state('');

  /** 将要写入母版的变更条目总数（冲突只提示，不计入）。 */
  let changeCount = $derived(
    preview
      ? preview.added.length +
          preview.updated.length +
          preview.assigned.length +
          preview.removed.length
      : 0,
  );

  /** 读取最新扫描结果并刷新预览，不写任何文件。 */
  async function scan() {
    scanning = true;
    error = '';
    preview = null;
    try {
      preview = await previewMcpImport();
    } catch (e) {
      error = `读取失败，${e instanceof Error ? e.message : String(e)}`;
    } finally {
      scanning = false;
    }
  }

  /** 提交当前预览版本；成功把导入摘要交回页面，失败保留弹窗允许重试。 */
  async function submit() {
    if (!preview || applying || changeCount === 0) return;
    applying = true;
    error = '';
    try {
      const r = await applyMcpImport(preview.revision);
      if (!r.ok) throw new Error(r.output);
      onClose(r.output);
    } catch (e) {
      error = `导入失败，${e instanceof Error ? e.message : String(e)}`;
    } finally {
      applying = false;
    }
  }

  /** 关闭弹窗；正在导入时不允许关闭。 */
  function cancel() {
    if (!applying) onClose();
  }

  onMount(() => {
    dialog.showModal();
    void scan();
  });
</script>

<dialog
  bind:this={dialog}
  aria-labelledby="mcp-import-title"
  oncancel={(e) => {
    e.preventDefault();
    cancel();
  }}
  onclick={(e) => {
    if (e.target === e.currentTarget) cancel();
  }}
  class="m-auto w-[min(760px,94vw)] max-w-none rounded-[var(--radius-lg)] border border-[var(--color-border-strong)] bg-[var(--color-bg)] text-sm text-[var(--color-text)] shadow-lg backdrop:bg-black/40"
>
  <div class="flex max-h-[min(820px,90vh)] flex-col">
    <header class="border-b border-[var(--color-border)] px-5 py-4">
      <h2 id="mcp-import-title" class="text-base font-semibold">从现有配置导入 MCP</h2>
      <p class="mt-1 text-xs leading-5 text-[var(--color-text-muted)]">
        只读扫描各 agent 当前启用的 MCP server，把母版同步为当前配置情况（新增、连接配置、分配关系与失效分配）。
        确认后只写入母版
        <span class="font-[var(--font-mono)]">~/.agents/mcp.toml</span>，不会修改各 agent 的配置文件。
      </p>
    </header>

    <div class="min-h-0 overflow-y-auto px-5 py-4">
      {#if scanning}
        <p role="status" class="py-6 text-[13px] text-[var(--color-text-muted)]">
          正在读取各 agent 的 MCP 配置…
        </p>
      {:else if preview}
        {#if changeCount === 0 && preview.conflicts.length === 0}
          <p class="py-8 text-center text-[13px] text-[var(--color-text-faint)]">
            没有可导入或更新的 server。
          </p>
        {:else}
          <div class="flex flex-col gap-4">
            {#if preview.added.length > 0}
              <section>
                <h3 class="mb-1.5 text-[12px] font-semibold text-[var(--color-ok)]">
                  新增 {preview.added.length} 个 server
                </h3>
                <ul class="flex flex-col gap-1.5">
                  {#each preview.added as line (line)}
                    <li
                      class="break-all rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-bg-subtle)] px-3 py-2 font-[var(--font-mono)] text-[12px]"
                    >
                      {line}
                    </li>
                  {/each}
                </ul>
              </section>
            {/if}

            {#if preview.updated.length > 0}
              <section>
                <h3 class="mb-1.5 text-[12px] font-semibold text-[var(--color-accent)]">
                  更新 {preview.updated.length} 条连接配置
                </h3>
                <ul class="flex flex-col gap-1.5">
                  {#each preview.updated as line (line)}
                    <li
                      class="break-all rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-bg-subtle)] px-3 py-2 font-[var(--font-mono)] text-[12px]"
                    >
                      {line}
                    </li>
                  {/each}
                </ul>
              </section>
            {/if}

            {#if preview.assigned.length > 0}
              <section>
                <h3 class="mb-1.5 text-[12px] font-semibold text-[var(--color-text)]">
                  同步分配 {preview.assigned.length} 项
                </h3>
                <ul class="flex flex-col gap-1.5">
                  {#each preview.assigned as line (line)}
                    <li
                      class="break-all rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-bg-subtle)] px-3 py-2 text-[12px]"
                    >
                      {line}
                    </li>
                  {/each}
                </ul>
              </section>
            {/if}

            {#if preview.removed.length > 0}
              <section>
                <h3 class="mb-1.5 text-[12px] font-semibold text-[var(--color-warn)]">
                  移除失效分配 {preview.removed.length} 项
                </h3>
                <ul class="flex flex-col gap-1.5">
                  {#each preview.removed as line (line)}
                    <li
                      class="break-all rounded-[var(--radius-md)] border border-[var(--color-warn)] bg-[var(--color-bg-subtle)] px-3 py-2 text-[12px] text-[var(--color-warn)]"
                    >
                      {line}
                    </li>
                  {/each}
                </ul>
              </section>
            {/if}

            {#if preview.conflicts.length > 0}
              <section>
                <h3 class="mb-1.5 text-[12px] font-semibold text-[var(--color-warn)]">
                  来源冲突 {preview.conflicts.length} 条（不会自动修改，请手动处理）
                </h3>
                <ul class="flex flex-col gap-1.5">
                  {#each preview.conflicts as line (line)}
                    <li
                      class="break-all rounded-[var(--radius-md)] border border-[var(--color-warn)] bg-[var(--color-bg-subtle)] px-3 py-2 text-[12px] text-[var(--color-warn)]"
                    >
                      {line}
                    </li>
                  {/each}
                </ul>
              </section>
            {/if}
          </div>
        {/if}
      {/if}

      {#if error}
        <p role="alert" class="mt-3 text-[12px] text-[var(--color-danger)]">{error}</p>
      {/if}
    </div>

    <footer class="border-t border-[var(--color-border)] px-5 py-3">
      <div class="flex flex-wrap items-center gap-2">
        <span class="mr-auto text-xs leading-5 text-[var(--color-text-muted)]" aria-live="polite">
          {#if preview}
            将写入 {changeCount} 项变更
            {#if preview.conflicts.length > 0}
              ，{preview.conflicts.length} 条冲突不会自动处理
            {/if}
          {/if}
        </span>
        <Button variant="ghost" disabled={scanning || applying} onclick={scan}>重新扫描</Button>
        <Button disabled={applying} onclick={cancel}>取消</Button>
        <Button
          variant="primary"
          disabled={scanning || applying || !preview || changeCount === 0}
          onclick={submit}
        >
          {applying ? '导入中…' : '确认导入'}
        </Button>
      </div>
    </footer>
  </div>
</dialog>
