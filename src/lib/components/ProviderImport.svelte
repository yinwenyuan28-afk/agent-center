<script lang="ts">
  /**
   * 导入预览。只把已选编号交给后端，关闭或取消不写文件。
   * onClose 收到写入数量时刷新主库，无参数表示取消。
   */
  import { onMount } from 'svelte';
  import { ChevronDown, ChevronRight } from '@lucide/svelte';
  import Button from './Button.svelte';
  import { previewProviderImport, applyProviderImport } from '../ipc';
  import type { ProviderImportPreview, ProviderImportRow } from '../types';

  let { onClose }: { onClose: (count?: number) => void } = $props();
  let dialog: HTMLDialogElement;
  let preview = $state<ProviderImportPreview | null>(null);
  let scanning = $state(false);
  let saving = $state(false);
  let error = $state('');
  // 以每行首个候选编号作索引。值为空表示保留主库，编号 0 也有效。
  let picks = $state<Record<number, number | undefined>>({});
  // 以分组编号为键记录是否展开。没有记录就是折叠，扫描后清空即恢复全部折叠。
  let expanded = $state<Record<string, boolean>>({});

  /** 查询当前行的候选编号，未勾选时返回 undefined。 */
  function picked(row: ProviderImportRow) {
    return picks[row.options[0].id];
  }

  /** 恢复默认或清空选择。只为缺失参数预选首选来源，已有值仍需明确授权覆盖。 */
  function reset(rows: ProviderImportRow[], clear = false) {
    for (const row of rows) {
      const id = row.options[0].id;
      const candidate = row.preferredId ?? (row.options.length === 1 ? id : undefined);
      picks[id] = clear || row.current ? undefined : candidate;
    }
  }

  /** 判断分组是否展开。无记录时为折叠，返回值表示当前是否展开。参数 id 为分组编号。 */
  function isExpanded(id: string) {
    return expanded[id] ?? false;
  }

  /** 切换分组展开状态。参数 id 为分组编号，无返回值。 */
  function toggleGroup(id: string) {
    expanded[id] = !isExpanded(id);
  }

  /**
   * 处理单组按钮：已选时清空本组并折叠，未选时恢复默认且保持展开状态。
   * 参数 groupId 为分组编号，rows 为本组行，clear 为是否清空选择，无返回值。
   */
  function resetGroup(groupId: string, rows: ProviderImportRow[], clear: boolean) {
    reset(rows, clear);
    if (clear) expanded[groupId] = false;
  }

  /** 全部取消：清空所有选择，并折叠所有分组。无参数、无返回值。 */
  function cancelAll() {
    picks = {};
    expanded = {};
  }

  // 新增 Provider 依赖密钥，新增模型的参数依赖模型本身。父项取消时不提交子项。
  let groups = $derived((preview?.groups ?? []).map(group => {
    const key = group.rows.find(r => r.action === 'key');
    const inactive = group.isNew && (!key || picked(key) === undefined);
    const excluded = new Set(group.rows.filter(r => r.action === 'model' && picked(r) === undefined).map(r => r.model));
    const rows = group.rows.map(row => ({
      row,
      disabled: (inactive && row.action !== 'key') || (row.action === 'field' && excluded.has(row.model)),
    }));
    const selected = rows.filter(r => !r.disabled && picked(r.row) !== undefined).map(r => r.row);
    return { group, rows, selected };
  }));
  let selected = $derived(groups.flatMap(g => g.selected));
  let overwrites = $derived(selected.filter(row => row.current).length);
  let newProviders = $derived(groups.filter(g => g.group.isNew && g.selected.length).length);
  let newModels = $derived(selected.filter(row => row.action === 'model').length);
  // 只列出已启用、尚未选择的覆盖项，避免替换用户刚刚手动改选的其他来源。
  let preferredUpdates = $derived(groups.flatMap(g => g.rows
    .filter(({ row, disabled }) => !disabled && row.current && row.preferredId != null && picked(row) === undefined)
    .map(({ row }) => row)));

  /** 在预览中批量勾选首选来源的现有参数，仍需点击确认导入才会写入。 */
  function choosePreferredUpdates() {
    for (const row of preferredUpdates) picks[row.options[0].id] = row.preferredId!;
  }

  /** 每次重新扫描都生成新版本，避免沿用上一轮的候选编号。 */
  async function scan() {
    scanning = true;
    error = '';
    preview = null;
    picks = {};
    expanded = {};
    try {
      preview = await previewProviderImport();
      for (const group of preview.groups) reset(group.rows);
    } catch (e) {
      error = `扫描失败，${e instanceof Error ? e.message : String(e)}`;
    } finally {
      scanning = false;
    }
  }

  /** 只有点击确认才提交当前选择。失败时保留预览，允许重试或重新扫描。 */
  async function submit() {
    if (saving || !preview || !selected.length) return;
    saving = true;
    error = '';
    try {
      const count = await applyProviderImport(preview.revision, selected.map(r => picked(r)!));
      onClose(count);
    } catch (e) {
      error = `导入失败，${e instanceof Error ? e.message : String(e)}`;
    } finally {
      saving = false;
    }
  }

  // 使用原生模态框限制焦点，Esc 与取消具有相同效果。
  onMount(() => {
    dialog.showModal();
    void scan();
  });
</script>

<dialog bind:this={dialog} aria-labelledby="import-title"
  oncancel={(e) => { e.preventDefault(); if (!saving) onClose(); }}
  class="m-auto w-[min(820px,94vw)] max-w-none rounded-[var(--radius-lg)] border border-[var(--color-border-strong)] bg-[var(--color-bg)] text-sm text-[var(--color-text)] shadow-lg backdrop:bg-black/40">
  <div class="flex max-h-[min(820px,90vh)] flex-col">
    <header class="border-b border-[var(--color-border)] px-5 py-4">
      <h2 id="import-title" class="text-base font-semibold">从 Agent 配置导入</h2>
      <p class="mt-1 text-xs leading-5 text-[var(--color-text-muted)]">
        仅写入主库 providers.toml，密钥以明文保存。默认勾选新增和补空项，覆盖已有值需手动选择。
        <br />协议仅对来源 Agent 生效。导入不会修改 Agent 配置，新增 Provider 需另行分配。
      </p>
    </header>

    <div class="min-h-0 overflow-y-auto px-5 py-2">
      {#if scanning}
        <p role="status" class="py-6">正在读取本地 Agent 配置…</p>
      {:else if preview}
        {#if !groups.length}
          <p class="py-5">未发现可导入的差异。</p>
        {:else}
          <div class="flex flex-wrap items-center gap-1 py-1">
            <span class="mr-auto text-xs">共 {groups.length} 个 Provider 有差异
              {#if preview.preferredLabel} · 输入输出参数优先使用 {preview.preferredLabel}{/if}
            </span>
            {#if preferredUpdates.length}
              <Button size="sm" disabled={saving} onclick={choosePreferredUpdates}>勾选 {preview.preferredLabel} 的 {preferredUpdates.length} 项覆盖</Button>
            {/if}
            <Button size="sm" variant="ghost" disabled={saving} onclick={() => groups.forEach(g => reset(g.group.rows))}>恢复默认</Button>
            <Button size="sm" variant="ghost" disabled={saving} onclick={cancelAll}>全部取消</Button>
          </div>
        {/if}
        {#each groups as { group, rows, selected: chosen } (group.id)}
          {@const open = isExpanded(group.id)}
          <section class="mb-3 overflow-hidden rounded-[var(--radius-md)] border border-[var(--color-border)]">
            <div class="flex flex-wrap items-center gap-2 bg-[var(--color-bg-muted)] px-3 py-2">
              <!-- 箭头与名称都可点开/收起整组；按钮文案本身不触发折叠切换 -->
              <button type="button" class="flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center rounded-[var(--radius-sm)] text-[var(--color-text-faint)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]"
                aria-expanded={open} aria-label={open ? '收起 ' + group.id : '展开 ' + group.id}
                onclick={() => toggleGroup(group.id)}>
                {#if open}<ChevronDown size={14} />{:else}<ChevronRight size={14} />{/if}
              </button>
              <button type="button" class="min-w-0 flex-1 cursor-pointer basis-48 text-left [overflow-wrap:anywhere]"
                aria-expanded={open} aria-label={open ? '收起 ' + group.id : '展开 ' + group.id}
                onclick={() => toggleGroup(group.id)}>
                <span class="block font-medium">
                  {#if group.isNew}<span class="mr-1 text-[var(--color-ok)]">新增</span>{/if}
                  {group.name}{group.name !== group.id ? ' · ' + group.id : ''}
                </span>
                <span class="mt-0.5 block text-xs text-[var(--color-text-muted)]">{group.baseUrl} · 默认 {group.kind}</span>
              </button>
              <span class="text-xs">已选 {chosen.length}/{rows.length}</span>
              <Button variant="outline" size="sm" disabled={saving}
                onclick={() => resetGroup(group.id, group.rows, chosen.length > 0)}>{chosen.length ? '取消本组' : '恢复默认'}</Button>
            </div>
            {#if open}
            {#each rows as { row, disabled } (row.options[0].id)}
              {@const id = row.options[0].id}
              {@const checked = picked(row) !== undefined}
              {@const multiple = row.options.length > 1}
              <div class="grid items-center gap-1 border-t border-[var(--color-border)] px-3 py-2 text-xs [overflow-wrap:anywhere] sm:grid-cols-[minmax(0,2fr)_minmax(0,3fr)] sm:gap-3" class:opacity-50={disabled}>
                <label for={'import-' + id} class="flex min-w-0 items-center gap-2 leading-5">
                  {#if !multiple}
                    <input id={'import-' + id} type="checkbox" checked={!disabled && checked} disabled={saving || disabled}
                      onchange={e => picks[id] = e.currentTarget.checked ? id : undefined} />
                  {/if}
                  <span>
                    {#if row.action === 'field'}<span class="block font-medium">{row.model}</span>{/if}
                    {#if row.current}<span class="text-[var(--color-warn)]">覆盖</span>
                    {:else if row.action === 'field'}<span class="text-[var(--color-ok)]">补充</span>{/if}
                    {row.label}{group.isNew && row.action === 'key' ? '（新增必选）' : ''}
                  </span>
                  {#if multiple}<span class="sr-only">请选择来源</span>{/if}
                </label>
                <div class="min-w-0 leading-5 max-sm:pl-5">
                  {#if row.current}<span class="text-[var(--color-text-muted)]">{row.current} → </span>{/if}
                  {#if multiple}
                    <select id={'import-' + id} aria-label={group.id + ' ' + row.model + ' ' + row.label + ' 来源'}
                      class="field-control w-full" disabled={disabled || saving} value={picked(row) ?? ''}
                      onchange={e => picks[id] = e.currentTarget.value === '' ? undefined : Number(e.currentTarget.value)}>
                      <option value="">{row.current ? '保留主库' : '暂不导入'} · 请选择来源</option>
                      {#each row.options as option}
                        <option value={option.id}>{option.id === row.preferredId ? '首选 · ' : ''}{option.value} · {option.source}</option>
                      {/each}
                    </select>
                  {:else}
                    <span class="font-medium">{row.options[0].value}</span>
                    <span class="ml-1 text-[var(--color-text-muted)]">· {row.options[0].source}</span>
                    {#if row.preferredId === id}<span class="ml-1 text-[var(--color-ok)]">首选</span>{/if}
                  {/if}
                </div>
              </div>
            {/each}
            {/if}
          </section>
        {/each}
        {#if preview.skipped.length}
          <details class="py-2 text-xs leading-6 text-[var(--color-text-muted)]">
            <summary class="cursor-pointer">已跳过 {preview.skipped.length} 项，查看原因</summary>
            {#each preview.skipped as reason}<p class="[overflow-wrap:anywhere]">{reason}</p>{/each}
          </details>
        {/if}
      {/if}
    </div>

    <footer class="border-t border-[var(--color-border)] px-5 py-3">
      {#if error}<p role="alert" class="mb-2 text-[var(--color-danger)]">{error}</p>
      {:else if newProviders}
        <p class="mb-2 text-xs text-[var(--color-text-muted)]">之后应用到 Agent 前，请先核对分配，未启用的同名配置可能被移除。</p>
      {/if}
      <div class="flex flex-wrap items-center gap-2">
        <div class="mr-auto text-xs leading-5" aria-live="polite">
          新增 {newProviders} 个 Provider、{newModels} 个模型
          {#if overwrites}<strong class="text-[var(--color-warn)]"> · 覆盖 {overwrites} 项</strong>{/if}
        </div>
        <Button variant="ghost" disabled={scanning || saving} onclick={scan}>重新扫描</Button>
        <Button disabled={saving} onclick={() => onClose()}>取消</Button>
        <Button variant="primary" disabled={saving || !selected.length} onclick={submit}>
          {saving ? '导入中…' : `确认导入 ${selected.length} 项`}
        </Button>
      </div>
    </footer>
  </div>
</dialog>
