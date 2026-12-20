<script lang="ts">
  /**
   * 指令映射页。
   *
   * 这是工具最核心的一屏：列出每个 agent 的源头、落脚点、实际用的链接方式、
   * 以及当前是否健康。健康状态靠真后端检测，浏览器预览时走假数据。
   */
  import { onMount } from 'svelte';
  import { RefreshCw, Plus, X } from '@lucide/svelte';
  import {
    composeAgentDocs,
    createDoc as createDocApi,
    listAgentDocs,
    listDocSegments,
    listMappings,
    readAgentDoc,
    readDoc,
    remap,
    repairMapping,
    saveAgentDoc,
    saveDoc as saveDocApi,
    syncMappings,
    unmap,
    updateDocSegments,
  } from '../lib/ipc';
  import type { AgentDoc, DocSegment, Mapping } from '../lib/types';
  import PageHead from '../lib/components/PageHead.svelte';
  import Button from '../lib/components/Button.svelte';
  import Badge from '../lib/components/Badge.svelte';
  import Log from '../lib/components/Log.svelte';
  import { cn } from '../lib/utils';

  let mappings = $state<Mapping[]>([]);
  let loading = $state(true);
  let busy = $state<string | null>(null);
  let log = $state('');

  // 母版内容区状态
  /** idle 表示还没读；ok 有内容；missing 文件不存在；error 读取失败 */
  let docState = $state<'loading' | 'ok' | 'missing' | 'error'>('loading');
  let docContent = $state('');
  let docError = $state('');
  let docBusy = $state(false);

  // ---- 片段选项卡 ----
  /** 每个 agent 的片段与合成状态。 */
  let agentDocs = $state<AgentDoc[]>([]);
  /** 当前编辑的是哪个片段。null = 通用母版。 */
  let activeDoc = $state<string | null>(null);
  /** 当前选中片段的已保存内容。 */
  let fragContent = $state('');
  /** 编辑中的草稿。通用和专用共用一套状态，切换时重置。 */
  let fragDraft = $state('');
  let fragEditing = $state(false);
  let fragBusy = $state(false);
  /** 最近一次保存被拒绝时的说明（多半是母版 § 标签写错），显示在输入框正下方。 */
  let fragError = $state('');

  /**
   * 当前片段是否有未保存改动。
   *
   * 通用母版的已保存内容存在 docContent 里（不是 fragContent），
   * 比对时得按当前选的是哪一个取，否则编辑通用母版时永远算「有改动」。
   */
  const fragDirty = $derived(
    fragEditing && fragDraft !== (activeDoc === null ? docContent : fragContent),
  );

  /** 有专用内容的 agent 数量，用于选项卡上的计数。 */
  const withSpecific = $derived(agentDocs.filter((d) => d.specificExists).length);

  /** 合成文件落后于片段内容的 agent 数量。 */
  const staleCount = $derived(agentDocs.filter((d) => d.composedStale).length);

  /** 母版 § 标签的错误说明。每个 agent 带的是同一条，取第一条就够。 */
  const segmentError = $derived(agentDocs.find((d) => d.segmentError)?.segmentError ?? null);

  /** 母版的 § 段总数。每个 agent 记录里都一样，取第一条。 */
  const segmentsTotal = $derived(agentDocs[0]?.segmentsTotal ?? 0);

  /** 不需要合成、直接读母版原文的 agent 数；其余的都是按段过滤后再读。 */
  const directReaders = $derived(
    agentDocs.filter((d) => !d.specificExists && d.composedPath === null).length,
  );

  /**
   * 文档正文的字号和字重，查看和编辑共用同一套：
   * 否则点「编辑」时文字会突然变大变小。
   */
  const docText = 'font-[var(--font-mono)] text-[14px] font-semibold leading-relaxed';

  // ---- 母版 § 段（逐段方框） ----

  /** 母版的全部 § 段，顺序与母版文件一致。 */
  let segments = $state<DocSegment[]>([]);
  /** 读段列表失败的说明（多半是母版标签有错）。 */
  let segLoadError = $state('');
  /** 改段保存/批量应用进行中。 */
  let segBusy = $state(false);
  /** 多选的段序号，选完可一起改适用范围。 */
  let selectedSegs = $state<number[]>([]);
  /** 正在逐段编辑的段序号，null 表示没有。 */
  let editingSeg = $state<number | null>(null);
  /** 逐段编辑中的正文草稿。 */
  let segDraftBody = $state('');
  /** 一段的适用范围：全体可见、或白名单、或黑名单。 */
  type ScopeKind = 'all' | 'allow' | 'exclude';
  let segDraftKind = $state<ScopeKind>('all');
  /** 逐段编辑中勾选的 agent：白名单勾「仅它们看」，黑名单勾「排除它们」。 */
  let segDraftAgents = $state<string[]>([]);
  /** 逐段保存被拒绝时的说明，显示在编辑框下方。 */
  let segError = $state('');
  /** 编辑对话框里正文输入框的引用，对话框打开时自动把焦点放进去。 */
  let segTextarea = $state<HTMLTextAreaElement | null>(null);
  $effect(() => {
    if (editingSeg !== null) segTextarea?.focus();
  });
  /** 批量改范围的选择。 */
  let batchKind = $state<ScopeKind>('allow');
  let batchAgents = $state<string[]>([]);
  let batchError = $state('');
  /** 批量改范围对话框是否打开。选完段只出一个入口按钮，点开才进对话框改。 */
  let batchOpen = $state(false);

  /** 一段的适用范围拆成「(kind，名单)」，全体可见时名单为空。 */
  function scopeOf(seg: DocSegment): { kind: ScopeKind; agents: string[] } {
    if (seg.agents) return { kind: 'allow', agents: [...seg.agents] };
    if (seg.exclude) return { kind: 'exclude', agents: [...seg.exclude] };
    return { kind: 'all', agents: [] };
  }

  /** 这个 agent 能不能看到这一段；切到它的选项卡时据此筛选。 */
  function segVisibleTo(seg: DocSegment, agent: string): boolean {
    if (seg.agents) return seg.agents.includes(agent);
    if (seg.exclude) return !seg.exclude.includes(agent);
    return true;
  }

  /** agent 标识对应的显示名，认不出来就原样显示标识。 */
  function agentName(id: string): string {
    return agentDocs.find((d) => d.agent === id)?.label ?? id;
  }

  /** 一段适用范围的短说法，如「仅 Codex」「排除 Cursor、Zed」。 */
  function scopeLabel(seg: DocSegment): string {
    const s = scopeOf(seg);
    if (s.kind === 'all') return '全体可见';
    const names = s.agents.map(agentName).join('、');
    return s.kind === 'allow' ? `仅 ${names}` : `排除 ${names}`;
  }

  /** 方框标题：有 id 用 id，没有就用它在母版里的起始行。 */
  function segTitle(seg: DocSegment): string {
    return seg.id ? `id=${seg.id}` : `第 ${seg.line} 行起`;
  }

  /** 在名单里加/去一个 agent，返回新名单。 */
  function toggleIn(list: string[], id: string): string[] {
    return list.includes(id) ? list.filter((x) => x !== id) : [...list, id];
  }

  /** 当前逐段编辑有没有未保存改动。 */
  function segIsDirty(): boolean {
    if (editingSeg === null) return false;
    const seg = segments.find((s) => s.index === editingSeg);
    if (!seg) return true;
    const orig = scopeOf(seg);
    return (
      segDraftBody !== seg.body.replace(/\r?\n$/, '') ||
      segDraftKind !== orig.kind ||
      segDraftAgents.join(',') !== orig.agents.join(',')
    );
  }

  /** 读母版的 § 段列表。失败只记说明，不清掉已有列表以外的内容。 */
  async function loadSegments() {
    try {
      segments = await listDocSegments();
      segLoadError = '';
    } catch (e) {
      segLoadError = e instanceof Error ? e.message : String(e);
      segments = [];
    }
  }

  /** 改段成功后的统一刷新：段列表、母版原文、片段状态、映射健康度都要跟上。 */
  async function refreshAfterSegSave() {
    await loadSegments();
    await loadDoc();
    await loadAgentDocs();
    await load();
  }

  /** 开始编辑某一段。有别的段正在改且没保存时，先确认放弃。 */
  function startSegEdit(seg: DocSegment) {
    if (editingSeg !== null && editingSeg !== seg.index && segIsDirty() && !confirm('放弃这段未保存的改动？')) {
      return;
    }
    editingSeg = seg.index;
    segDraftBody = seg.body.replace(/\r?\n$/, '');
    const s = scopeOf(seg);
    segDraftKind = s.kind;
    segDraftAgents = s.agents;
    segError = '';
  }

  function cancelSegEdit() {
    if (segIsDirty() && !confirm('放弃未保存的改动？')) return;
    editingSeg = null;
    segError = '';
  }

  /**
   * 保存正在编辑的这一段（正文 + 适用范围一起）。
   *
   * 后端写之前会验标签；被拒绝时停在编辑状态并把原因显示出来，草稿不丢。
   */
  async function saveSegEdit() {
    if (editingSeg === null) return;
    if (segDraftKind !== 'all' && segDraftAgents.length === 0) {
      segError =
        segDraftKind === 'allow'
          ? '白名单至少勾一个 agent，或者改成全体可见'
          : '黑名单至少勾一个 agent，或者改成全体可见';
      return;
    }
    segBusy = true;
    segError = '';
    try {
      const r = await updateDocSegments([
        {
          index: editingSeg,
          body: segDraftBody,
          scopeKind: segDraftKind,
          scopeAgents: segDraftKind === 'all' ? [] : segDraftAgents,
        },
      ]);
      log = r.output;
      if (!r.ok) {
        segError = r.output;
        return;
      }
      editingSeg = null;
      await refreshAfterSegSave();
    } catch (e) {
      segError = `保存失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      segBusy = false;
    }
  }

  function toggleSelect(index: number) {
    selectedSegs = selectedSegs.includes(index)
      ? selectedSegs.filter((i) => i !== index)
      : [...selectedSegs, index];
  }

  function selectAllSegments() {
    selectedSegs = segments.map((s) => s.index);
  }

  function clearSelection() {
    selectedSegs = [];
    batchError = '';
    batchOpen = false;
  }

  /**
   * 把多选的几段一起改适用范围（正文不动）。
   *
   * 同一句范围应用到每段：全体可见直接清掉限制；白名单/黑名单用勾选的名单。
   */
  async function applyBatchScope() {
    if (selectedSegs.length === 0) return;
    if (batchKind !== 'all' && batchAgents.length === 0) {
      batchError =
        batchKind === 'allow'
          ? '白名单至少勾一个 agent，或者改成全体可见'
          : '黑名单至少勾一个 agent，或者改成全体可见';
      return;
    }
    const what =
      batchKind === 'all'
        ? '全体可见（清掉每段原有的限制）'
        : batchKind === 'allow'
          ? `白名单（仅 ${batchAgents.map(agentName).join('、')} 看）`
          : `黑名单（排除 ${batchAgents.map(agentName).join('、')}）`;
    if (!confirm(`把选中的 ${selectedSegs.length} 段都改成「${what}」？正文不变。`)) return;

    segBusy = true;
    batchError = '';
    try {
      const r = await updateDocSegments(
        selectedSegs.map((index) => ({
          index,
          body: null,
          scopeKind: batchKind,
          scopeAgents: batchKind === 'all' ? [] : batchAgents,
        })),
      );
      log = r.output;
      if (!r.ok) {
        batchError = r.output;
        return;
      }
      selectedSegs = [];
      batchAgents = [];
      batchOpen = false;
      await refreshAfterSegSave();
    } catch (e) {
      batchError = `应用失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      segBusy = false;
    }
  }

  /** 当前选中的 agent 记录。null 表示在看通用母版。 */
  const activeAgent = $derived(
    activeDoc === null ? null : (agentDocs.find((d) => d.agent === activeDoc) ?? null),
  );

  /** 把健康状态翻成界面用词，只在需要行动时用强色。 */
  function healthLabel(m: Mapping): { text: string; tone: 'ok' | 'warn' | 'danger' | 'plain' } {
    // 已取消优先：用户主动关掉的东西不该显示成「坏了」
    if (m.disabled) return { text: '已取消', tone: 'plain' };
    if (!m.installed) return { text: '未安装', tone: 'plain' };
    switch (m.health) {
      case 'ok':
        return { text: '正常', tone: 'ok' };
      case 'drifted':
        return { text: '内容已漂移', tone: 'warn' };
      case 'broken':
        return { text: '链接断开', tone: 'danger' };
      default:
        return { text: '待同步', tone: 'warn' };
    }
  }

  /** 链接方式的中文说明。用户不需要知道技术细节，但需要知道有没有权限要求。 */
  function kindLabel(kind: Mapping['actual']): string {
    switch (kind) {
      case 'symlink':
        return '符号链接';
      case 'junction':
        return '目录连接';
      case 'hardlink':
        return '硬链接';
      case 'copy':
        return '副本';
      default:
        return '—';
    }
  }

  async function load() {
    loading = true;
    try {
      mappings = await listMappings();
    } catch (e) {
      log = `读取失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      loading = false;
    }
  }

  async function runSync(dryRun: boolean) {
    busy = dryRun ? 'preview' : 'sync';
    try {
      const r = await syncMappings(dryRun);
      log = r.output;
      if (!dryRun) await load();
    } catch (e) {
      log = `失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      busy = null;
    }
  }

  async function repair(agent: string) {
    busy = agent;
    try {
      const r = await repairMapping(agent);
      log = r.output;
      await load();
    } catch (e) {
      log = `失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      busy = null;
    }
  }

  /** 取消映射：删掉目标位置的链接，并记下不再同步。 */
  async function cancelMapping(m: Mapping) {
    const ok = confirm(
      `取消 ${m.label} 的映射？\n\n` +
        `会删掉 ${m.target} 处的链接。\n` +
        `母版文件不受影响；如果那个文件内容与母版不同，会先移进 ~/.agents/backup/。\n\n` +
        `取消后「同步全部」会跳过它，随时可以点「恢复映射」重建。`,
    );
    if (!ok) return;

    busy = m.agent;
    try {
      const r = await unmap(m.agent);
      log = r.output;
      await load();
    } catch (e) {
      log = `取消失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      busy = null;
    }
  }

  /** 恢复映射：清掉「已取消」标记并立刻重建链接。 */
  async function restoreMapping(m: Mapping) {
    busy = m.agent;
    try {
      const r = await remap(m.agent);
      log = r.output;
      await load();
    } catch (e) {
      log = `恢复失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      busy = null;
    }
  }

  /** 读取母版文件内容。文件不存在不算错误，单独用 missing 状态表达。 */
  async function loadDoc() {
    docState = 'loading';
    try {
      const r = await readDoc();
      if (!r.exists) {
        docState = 'missing';
        docContent = '';
        return;
      }
      docContent = r.content;
      docState = 'ok';
    } catch (e) {
      docError = e instanceof Error ? e.message : String(e);
      docState = 'error';
    }
  }

  /** 用当前已有内容或一个空白模板创建母版文件。 */
  async function createDoc() {
    docBusy = true;
    try {
      const template = '# 全局工作方法\n\n在这里写所有 agent 共用的规则。\n';
      const r = await createDocApi(template);
      log = r.output;
      if (r.ok) {
        await loadDoc();
        await load();
      }
    } catch (e) {
      log = `创建失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      docBusy = false;
    }
  }

  // ---- 片段选项卡 ----

  /** 读所有 agent 的片段与合成状态。 */
  async function loadAgentDocs() {
    try {
      agentDocs = await listAgentDocs();
    } catch (e) {
      log = `读取片段状态失败：${e instanceof Error ? e.message : String(e)}`;
    }
  }

  /**
   * 切筛选（null = 通用母版；某个 agent = 看它实际启用的那些段）。
   *
   * 有未保存改动（逐段编辑或整份编辑）时先确认放弃。
   * 切换时清掉多选、退出逐段编辑——选中的段是按通用视角选的，换个 agent
   * 还留着容易误改。
   */
  async function switchDoc(agent: string | null) {
    if (fragEditing && fragDirty && !confirm('放弃未保存的改动？')) return;
    if (editingSeg !== null && segIsDirty() && !confirm('放弃这段未保存的改动？')) return;

    activeDoc = agent;
    fragEditing = false;
    fragDraft = '';
    fragError = '';
    editingSeg = null;
    segError = '';
    selectedSegs = [];
    batchError = '';
    batchOpen = false;

    if (agent === null) {
      await loadDoc();
      await loadSegments();
      return;
    }

    fragContent = '';
    try {
      const r = await readAgentDoc(agent);
      fragContent = r.exists ? r.content : '';
    } catch (e) {
      log = `读取片段失败：${e instanceof Error ? e.message : String(e)}`;
    }
  }

  /** 进入编辑。专用片段不存在时也能进入 —— 这就是"新建"的入口。 */
  function startFragEdit() {
    fragDraft = activeDoc === null ? docContent : fragContent;
    fragEditing = true;
    fragError = '';
  }

  function cancelFragEdit() {
    if (fragDirty && !confirm('放弃未保存的改动？')) return;
    fragEditing = false;
    fragDraft = '';
    fragError = '';
  }

  /**
   * 保存当前片段。
   *
   * 通用母版和专用片段的保存走不同命令，但成功后的动作一样：
   * 重新拉片段状态（合成会变成"待更新"），再刷新映射健康度。
   *
   * 后端拒绝保存时（母版 § 标签写错）停在编辑状态，草稿原样留着，
   * 并把原因显示在输入框正下方。
   */
  async function saveFrag() {
    fragBusy = true;
    fragError = '';
    try {
      if (activeDoc === null) {
        const r = await saveDocApi(fragDraft);
        log = r.output;
        if (!r.ok) {
          fragError = r.output;
          return;
        }
        docContent = fragDraft;
      } else {
        const r = await saveAgentDoc(activeDoc, fragDraft);
        log = r.output;
        if (!r.ok) {
          fragError = r.output;
          return;
        }
        fragContent = fragDraft;
      }
      fragEditing = false;
      fragDraft = '';
      await loadSegments();
      await loadAgentDocs();
      await load();
    } catch (e) {
      log = `保存失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      fragBusy = false;
    }
  }

  /**
   * 取消某个 agent 的专用片段。
   *
   * 传空内容给后端即可：它会删片段、清合成文件，链接下次同步时收回通用母版。
   */
  async function clearSpecific(agent: string) {
    if (
      !confirm(
        `取消 ${agent} 的专用片段？\n\n片段文件会被删（旧版先备份到 ~/.agents/backup/），` +
          `${agent} 之后只剩通用部分（母版里它看得到的段）。下次同步时会自动改接。`,
      )
    ) {
      return;
    }
    fragBusy = true;
    try {
      const r = await saveAgentDoc(agent, '');
      log = r.output;
      if (r.ok) {
        fragContent = '';
        fragEditing = false;
        fragDraft = '';
        fragError = '';
        await loadAgentDocs();
        await load();
      }
    } catch (e) {
      log = `取消失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      fragBusy = false;
    }
  }

  /** 生成所有落后的合成文件，然后同步一次链接。 */
  async function composeAndSync() {
    busy = 'compose';
    try {
      const r = await composeAgentDocs(false);
      log = r.output;
      await loadAgentDocs();
      await runSync(false);
    } catch (e) {
      log = `生成失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      busy = null;
    }
  }

  onMount(async () => {
    await load();
    await loadDoc();
    await loadSegments();
    await loadAgentDocs();
  });

  const online = $derived(mappings.filter((m) => m.installed).length);
  const healthy = $derived(mappings.filter((m) => m.health === 'ok').length);
</script>

<!-- 适用范围选择器：单条编辑和多选批量共用。
     kind 是当前选的范围类型，picked 是已勾选的 agent；
     setKind 切范围类型，toggle 加/去一个 agent。 -->
{#snippet scopePicker(kind: ScopeKind, picked: string[], setKind: (k: ScopeKind) => void, toggle: (id: string) => void)}
  <div class="flex flex-col gap-2">
    <div class="flex flex-wrap items-center gap-1.5" role="radiogroup" aria-label="适用范围">
      <span class="text-[11px] text-[var(--color-text-faint)]">适用范围</span>
      {#each [{ k: 'all' as ScopeKind, t: '全体可见' }, { k: 'allow' as ScopeKind, t: '白名单（仅勾选的看）' }, { k: 'exclude' as ScopeKind, t: '黑名单（排除勾选的）' }] as opt (opt.k)}
        <button
          type="button"
          role="radio"
          aria-checked={kind === opt.k}
          onclick={() => setKind(opt.k)}
          class={cn(
            'rounded-[var(--radius-sm)] px-2 py-1 text-[12px] transition-colors',
            kind === opt.k
              ? 'bg-[var(--color-text)] font-medium text-[var(--color-bg)]'
              : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
          )}
        >
          {opt.t}
        </button>
      {/each}
    </div>
    {#if kind !== 'all'}
      <div class="flex flex-wrap gap-1.5">
        {#each agentDocs as d (d.agent)}
          {@const on = picked.includes(d.agent)}
          <button
            type="button"
            aria-pressed={on}
            title={d.agent}
            onclick={() => toggle(d.agent)}
            class={cn(
              'rounded-full px-2.5 py-1 text-[12px] transition-colors',
              on
                ? 'bg-[var(--color-info-bg)] font-medium text-[var(--color-info)]'
                : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
            )}
          >
            {on ? '✓ ' : ''}{d.label}
          </button>
        {/each}
      </div>
      <div class="text-[11px] text-[var(--color-text-faint)]">
        {kind === 'allow'
          ? '只有勾选的 agent 能看到这段。'
          : '勾选的 agent 看不到这段，其余 agent 都能看到。'}
      </div>
    {/if}
  </div>
{/snippet}

<!-- 按 Esc 关掉编辑对话框（有未保存改动时照常先确认） -->
<svelte:window
  onkeydown={(e: KeyboardEvent) => {
    if (e.key !== 'Escape') return;
    if (editingSeg !== null) cancelSegEdit();
    else if (batchOpen) batchOpen = false;
  }}
/>

<PageHead title="AGENTS文档映射">
  把这些 agent 各自读取的 AGENTS 文档，统一指向同一份母版。
</PageHead>

<div class="mb-4 flex flex-wrap items-center gap-2">
  <Button variant="primary" onclick={() => runSync(false)} disabled={busy !== null}>
    {busy === 'sync' ? '同步中…' : '同步全部'}
  </Button>
  <Button onclick={() => runSync(true)} disabled={busy !== null}>预览变更</Button>
  <Button variant="ghost" onclick={load} disabled={busy !== null}>
    <RefreshCw size={14} />
    刷新
  </Button>
  <span class="flex-1"></span>
  {#if !loading}
    <span class="text-xs text-[var(--color-text-muted)]">
      {healthy} / {online} 个已同步
    </span>
  {/if}
</div>

<!-- 文档片段区：通用母版 + 每个 agent 的专用补充 -->
<div class="mb-4 rounded-[var(--radius-lg)] border border-[var(--color-border)]">
  <div class="flex items-center gap-2 border-b border-[var(--color-border)] px-4 py-2.5">
    <span class="text-[13px] font-medium">指令文档</span>
    <span class="font-[var(--color-text-faint)] text-[11px]">
      {activeDoc === null
        ? (agentDocs[0]?.commonPath ?? '~/.agents/AGENTS.md')
        : (activeAgent?.specificPath ?? '')}
    </span>
    <span class="flex-1"></span>
    {#if fragEditing}
      <Button size="sm" variant="primary" onclick={saveFrag} disabled={fragBusy}>
        {fragBusy ? '保存中…' : '保存'}
      </Button>
      <Button size="sm" variant="ghost" onclick={cancelFragEdit} disabled={fragBusy}>取消</Button>
    {:else if activeDoc === null}
      <!-- 通用视角逐段编辑走方框里的「编辑」；这里的整份编辑留给加段、调序这类整篇改动 -->
      <Button size="sm" variant="ghost" onclick={startFragEdit} disabled={docState !== 'ok'}>
        整份编辑
      </Button>
      <Button size="sm" variant="ghost" onclick={() => switchDoc(activeDoc)}>
        <RefreshCw size={13} />
      </Button>
    {:else}
      <Button size="sm" onclick={startFragEdit}>
        {activeAgent?.specificExists ? '编辑专用片段' : '添加专用补充'}
      </Button>
      <Button size="sm" variant="ghost" onclick={() => switchDoc(activeDoc)}>
        <RefreshCw size={13} />
      </Button>
    {/if}
  </div>

  <!-- 片段选项卡。通用永远在最左；agent 只在有专用片段时标 ✎ -->
  <div class="flex flex-wrap gap-1 border-b border-[var(--color-border)] px-4 py-2">
    <button
      class={cn(
        'rounded-[var(--radius-sm)] px-2.5 py-1 text-[12px] transition-colors',
        activeDoc === null
          ? 'bg-[var(--color-text)] text-[var(--color-bg)]'
          : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
      )}
      onclick={() => switchDoc(null)}
    >
      通用
    </button>
    {#each agentDocs as d (d.agent)}
      <button
        class={cn(
          'inline-flex items-center gap-1 rounded-[var(--radius-sm)] px-2.5 py-1 text-[12px] transition-colors',
          activeDoc === d.agent
            ? 'bg-[var(--color-text)] text-[var(--color-bg)]'
            : d.specificExists
              ? 'bg-[var(--color-info-bg)] text-[var(--color-info)] hover:brightness-95'
              : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
        )}
        title={
          d.specificExists
            ? `${d.label} 启用母版 ${d.segmentsIncluded}/${d.segmentsTotal} 段，另有专用片段`
            : d.segmentsExcluded.length > 0
              ? `${d.label} 启用母版 ${d.segmentsIncluded}/${d.segmentsTotal} 段，看不到 ${d.segmentsExcluded.join('、')}`
              : `${d.label} 启用整份母版 ${d.segmentsTotal} 段`
        }
        onclick={() => switchDoc(d.agent)}
      >
        {d.label}
        {#if d.specificExists}
          <span aria-label="有专用内容">✎</span>
        {/if}
        {#if d.composedStale}
          <span class="text-[var(--color-warn)]" title="合成文件待更新">•</span>
        {/if}
      </button>
    {/each}
    <span class="ml-1 self-center text-[11px] text-[var(--color-text-faint)]">
      {withSpecific} / {agentDocs.length} 个有专用内容
    </span>
  </div>

  <div class="p-4">
    <!-- 标签写错：最要紧的一条，放在最前面。这时不修母版，生成和同步都做不了 -->
    {#if segmentError}
      <div
        class="mb-3 rounded-[var(--radius-md)] border border-[var(--color-danger)] bg-[var(--color-danger-bg)] px-3 py-2 text-[12px] text-[var(--color-danger)]"
      >
        母版的 § 标签有错，生成和同步都会整次中止。用右上角「整份编辑」修正后再刷新：
        <span class="whitespace-pre-wrap">{segmentError}</span>
      </div>
    {/if}

    <!-- 顶部提示：有合成文件落后时统一给一个动作 -->
    {#if staleCount > 0 && !segmentError}
      <div
        class="mb-3 flex flex-wrap items-center gap-2 rounded-[var(--radius-md)] border border-[var(--color-warn)] bg-[var(--color-warn-bg)] px-3 py-2"
      >
        <span class="text-[12px] text-[var(--color-warn)]">
          {staleCount} 个 agent 的合成文档还没更新，它们现在读到的还是旧内容。
        </span>
        <span class="flex-1"></span>
        <Button size="sm" variant="primary" onclick={composeAndSync} disabled={busy !== null || fragBusy}>
          {busy === 'compose' ? '生成中…' : '生成并同步'}
        </Button>
      </div>
    {/if}

    {#if fragEditing}
      <textarea
        class="h-[360px] w-full resize-y rounded-[var(--radius-md)] border border-[var(--color-border-strong)] bg-[var(--color-bg)] px-3 py-2 {docText} text-[var(--color-text)] focus:border-transparent focus:outline-2 focus:outline-[var(--color-accent)]"
        bind:value={fragDraft}
        spellcheck="false"
        placeholder={activeDoc === null
          ? '所有 agent 共用的规则写这里'
          : `只给 ${activeAgent?.label ?? ''} 的补充内容。留空保存等于取消专用。`}
      ></textarea>
      {#if fragError}
        <div class="mt-1.5 whitespace-pre-wrap text-[12px] text-[var(--color-danger)]">
          {fragError}
        </div>
      {/if}
      {#if fragDirty}
        <div class="mt-1.5 text-[11px] text-[var(--color-warn)]">有未保存的改动</div>
      {/if}
      {#if activeDoc !== null && fragContent}
        <div class="mt-1.5 flex items-center gap-2">
          <span class="text-[11px] text-[var(--color-text-faint)]">不想保留这条专用内容？</span>
          <button
            class="text-[11px] text-[var(--color-danger)] underline-offset-2 hover:underline"
            onclick={() => clearSpecific(activeDoc!)}
            disabled={fragBusy}
          >
            取消专用片段
          </button>
        </div>
      {/if}
    {:else if docState === 'loading' && segments.length === 0}
      <div class="h-24 animate-pulse rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)]"></div>
    {:else if activeDoc === null && docState === 'missing'}
      <div class="py-6 text-center text-[13px] text-[var(--color-text-faint)]">
        通用母版还不存在。所有 agent 现在都读不到任何指令。
        <div class="mt-3">
          <Button size="sm" variant="primary" onclick={createDoc} disabled={docBusy}>
            {docBusy ? '创建中…' : '创建通用母版'}
          </Button>
        </div>
      </div>
    {:else if activeDoc === null && docState === 'error'}
      <div class="py-6 text-center text-[13px] text-[var(--color-danger)]">{docError}</div>
    {:else if segLoadError}
      <div
        class="rounded-[var(--radius-md)] border border-[var(--color-danger)] bg-[var(--color-danger-bg)] px-3 py-2 text-[12px] text-[var(--color-danger)]"
      >
        段列表读不出来：{segLoadError}。母版标签修正后点右上角刷新重新读取。
      </div>
    {:else}
      <!-- 当前筛选下看到的段：通用看全部，agent 看它启用的那些（被排除的置灰） -->
      <!-- 列表头：当前筛选的说明 + 全选/清空 -->
      <div class="mb-2 flex flex-wrap items-center gap-2">
        {#if activeDoc === null}
          <span class="text-[12px] text-[var(--color-text-muted)]">
            母版共 {segments.length} 段。点某段的「编辑」改正文或适用范围；勾选多段可一起改适用范围。
          </span>
        {:else}
          <span class="text-[12px] text-[var(--color-text-muted)]">
            {activeAgent?.label} 启用 {segments.filter((s) => segVisibleTo(s, activeDoc!)).length}/{segments.length} 段
            {#if activeAgent?.segmentsExcluded.length}
              ，看不到 {activeAgent.segmentsExcluded.join('、')}
            {/if}
            。置灰的是它看不到的段。
          </span>
        {/if}
        <span class="flex-1"></span>
        <button
          type="button"
          class="text-[12px] text-[var(--color-info)] underline-offset-2 hover:underline"
          onclick={selectAllSegments}
          disabled={segBusy}
        >
          全选
        </button>
        <button
          type="button"
          class="text-[12px] text-[var(--color-text-muted)] underline-offset-2 hover:underline"
          onclick={clearSelection}
          disabled={segBusy}
        >
          清空选择
        </button>
      </div>

      {#if selectedSegs.length > 0}
        <!-- 多选后只多一条操作条：点「修改适用范围」再去对话框里选范围、应用 -->
        <div
          class="mb-3 flex flex-wrap items-center gap-2 rounded-[var(--radius-md)] border border-[var(--color-accent)] bg-[var(--color-bg-hover)] px-3 py-2"
        >
          <span class="text-[12px] font-medium text-[var(--color-text)]">
            已选 {selectedSegs.length} 段
          </span>
          <span class="text-[11px] text-[var(--color-text-faint)]">
            正文不变，点按钮进对话框一起改它们的适用范围
          </span>
          <span class="flex-1"></span>
          <Button size="sm" variant="primary" onclick={() => (batchOpen = true)} disabled={segBusy}>
            修改适用范围
          </Button>
          <Button size="sm" variant="ghost" onclick={clearSelection} disabled={segBusy}>
            清空选择
          </Button>
        </div>
      {/if}

      {#if segments.length === 0}
        <div class="py-6 text-center text-[13px] text-[var(--color-text-faint)]">
          母版还没有任何段落。点右上角「整份编辑」写第一条指令进来
          （每条以单独一行的 § 开头，多条之间各一行）。
        </div>
      {:else}
        <div class="flex flex-col gap-2.5">
          {#each segments as seg (seg.index)}
            {@const scope = scopeOf(seg)}
            {@const picked = selectedSegs.includes(seg.index)}
            {@const visibleHere = activeDoc === null || segVisibleTo(seg, activeDoc)}
            <div
              class={cn(
                'overflow-hidden rounded-[var(--radius-md)] border',
                picked || editingSeg === seg.index
                  ? 'border-[var(--color-accent)] bg-[var(--color-bg-hover)]'
                  : 'border-[var(--color-border)] bg-[var(--color-bg-muted)]',
                activeDoc !== null && !visibleHere ? 'opacity-55' : '',
              )}
            >
              <div class="flex flex-wrap items-center gap-2 px-3 pt-2">
                <input
                  type="checkbox"
                  checked={picked}
                  onchange={() => toggleSelect(seg.index)}
                  disabled={segBusy}
                  aria-label="选中这段，可多选后一起改适用范围"
                  title="选中这段，可多选后一起改适用范围"
                  class="h-3.5 w-3.5 shrink-0 accent-[var(--color-accent)]"
                />
                <Badge
                  tone={scope.kind === 'all' ? 'plain' : scope.kind === 'allow' ? 'info' : 'warn'}
                >
                  {scopeLabel(seg)}
                </Badge>
                {#if activeDoc !== null}
                  <Badge tone={visibleHere ? 'ok' : 'plain'}>
                    {visibleHere ? `${activeAgent?.label ?? ''} 启用` : `${activeAgent?.label ?? ''} 未启用`}
                  </Badge>
                {/if}
                <span class="flex-1"></span>
                <Button size="sm" variant="ghost" onclick={() => startSegEdit(seg)} disabled={segBusy}>
                  编辑
                </Button>
              </div>

              <pre
                class="m-0 whitespace-pre-wrap break-words px-3 pb-2.5 pt-1.5 {docText} text-[var(--color-text)]">{seg.body.replace(/\r?\n$/, '')}</pre>
            </div>
          {/each}

          {#if activeDoc !== null}
            {#if fragContent}
              <div
                class="overflow-hidden rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-info-bg)]"
              >
                <div class="flex flex-wrap items-center gap-2 px-3 pt-2">
                  <span class="text-[12px] font-semibold text-[var(--color-info)]">专用片段</span>
                  <Badge tone="info">仅 {activeAgent?.label}</Badge>
                  {#if activeAgent?.composedStale}
                    <Badge tone="warn">合成待更新</Badge>
                  {:else}
                    <Badge tone="ok">合成已最新</Badge>
                  {/if}
                  <span class="flex-1"></span>
                  <span class="font-[var(--font-mono)] text-[11px] text-[var(--color-text-faint)]">
                    合成后 {activeAgent?.bytes ?? 0} 字节 · 落点 {activeAgent?.target}
                  </span>
                </div>
                <pre
                  class="m-0 whitespace-pre-wrap break-words px-3 pb-2.5 pt-1.5 {docText} text-[var(--color-text)]">{fragContent.replace(/\r?\n$/, '')}</pre>
              </div>
            {:else}
              <div
                class="rounded-[var(--radius-md)] border border-dashed border-[var(--color-border-strong)] px-3 py-4 text-center"
              >
                <div class="text-[12px] text-[var(--color-text-muted)]">
                  {activeAgent?.label} 没有专用片段，上面启用的这些段就是它读到的全部内容。
                </div>
                <div class="mt-2.5">
                  <Button size="sm" variant="primary" onclick={startFragEdit}>
                    <Plus size={13} />
                    添加专用补充
                  </Button>
                </div>
              </div>
            {/if}
          {/if}
        </div>
      {/if}

      {#if activeDoc === null}
        <div class="mt-2 text-[11px] text-[var(--color-text-faint)]">
          {docContent.split('\n').length} 行 · {new Blob([docContent]).size} 字节 ·
          {segmentsTotal} 段 ·
          {directReaders} 个 agent 直接读这份{agentDocs.length - directReaders > 0
            ? `，${agentDocs.length - directReaders} 个按段过滤后再读`
            : ''}
        </div>
        <!-- 标签怎么写：不写这条，用户得翻文档才知道分隔行上能带东西 -->
        <div class="mt-1 text-[11px] leading-relaxed text-[var(--color-text-faint)]">
          分段用单独一行的 §。要限定某段给谁看，在那一行 § 后面接着写
          <span class="font-[var(--font-mono)]">id=名字</span>、
          <span class="font-[var(--font-mono)]">agents=a,b</span>（只给它们看）或
          <span class="font-[var(--font-mono)]">exclude=a,b</span>（不给它们看），几项之间用空格分开。
          上面点「编辑」改范围不用手写标签，存的时候自动写好。
        </div>
      {/if}
    {/if}
  </div>

  <!-- 逐段编辑对话框：点方框上的「编辑」弹出，不改动列表页本身。
       段的 id 只在这里出现，列表里不占高度。 -->
  {#if editingSeg !== null}
    {@const seg = segments.find((s) => s.index === editingSeg)}
    {#if seg}
      <div
        class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
        role="presentation"
        onclick={(e) => {
          if (e.target === e.currentTarget) cancelSegEdit();
        }}
      >
        <div
          role="dialog"
          aria-modal="true"
          aria-label="编辑指令"
          class="flex max-h-[85vh] w-full max-w-2xl flex-col overflow-hidden rounded-[var(--radius-lg)] border border-[var(--color-border)] bg-[var(--color-bg)] shadow-xl"
        >
          <div class="flex items-center gap-2 border-b border-[var(--color-border)] px-4 py-3">
            <span class="text-[14px] font-semibold text-[var(--color-text)]">编辑指令</span>
            <span class="font-[var(--font-mono)] text-[12px] text-[var(--color-text-faint)]">
              {segTitle(seg)} · 母版第 {seg.line} 行起
            </span>
            <span class="flex-1"></span>
            <button
              type="button"
              aria-label="关闭"
              onclick={cancelSegEdit}
              class="flex h-7 w-7 items-center justify-center rounded-[var(--radius-sm)] text-[var(--color-text-muted)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]"
            >
              <X size={15} />
            </button>
          </div>
          <div class="overflow-y-auto px-4 py-3">
            <textarea
              bind:this={segTextarea}
              class="h-[240px] w-full resize-y rounded-[var(--radius-md)] border border-[var(--color-border-strong)] bg-[var(--color-bg)] px-3 py-2 {docText} text-[var(--color-text)] focus:outline-2 focus:outline-[var(--color-accent)]"
              bind:value={segDraftBody}
              spellcheck="false"
              placeholder="这段指令的正文"
            ></textarea>
            <div class="mt-3">
              {@render scopePicker(
                segDraftKind,
                segDraftAgents,
                (k) => (segDraftKind = k),
                (id) => (segDraftAgents = toggleIn(segDraftAgents, id)),
              )}
            </div>
            {#if segError}
              <div class="mt-2 whitespace-pre-wrap text-[12px] text-[var(--color-danger)]">
                {segError}
              </div>
            {/if}
          </div>
          <div
            class="flex flex-wrap items-center gap-2 border-t border-[var(--color-border)] px-4 py-3"
          >
            <Button size="sm" variant="primary" onclick={saveSegEdit} disabled={segBusy}>
              {segBusy ? '保存中…' : '保存'}
            </Button>
            <Button size="sm" variant="ghost" onclick={cancelSegEdit} disabled={segBusy}>
              取消
            </Button>
            <span class="text-[11px] text-[var(--color-text-faint)]">
              保存后点上面的「同步全部」才会分发到各 agent
            </span>
          </div>
        </div>
      </div>
    {/if}
  {/if}

  <!-- 批量改范围对话框：多选后点操作条上的按钮打开，只改范围、正文不动 -->
  {#if batchOpen && selectedSegs.length > 0}
    <div
      class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
      role="presentation"
      onclick={(e) => {
        if (e.target === e.currentTarget) batchOpen = false;
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="批量修改适用范围"
        class="flex max-h-[85vh] w-full max-w-xl flex-col overflow-hidden rounded-[var(--radius-lg)] border border-[var(--color-border)] bg-[var(--color-bg)] shadow-xl"
      >
        <div class="flex items-center gap-2 border-b border-[var(--color-border)] px-4 py-3">
          <span class="text-[14px] font-semibold text-[var(--color-text)]">批量修改适用范围</span>
          <Badge tone="info">已选 {selectedSegs.length} 段</Badge>
          <span class="flex-1"></span>
          <button
            type="button"
            aria-label="关闭"
            onclick={() => (batchOpen = false)}
            class="flex h-7 w-7 items-center justify-center rounded-[var(--radius-sm)] text-[var(--color-text-muted)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]"
          >
            <X size={15} />
          </button>
        </div>
        <div class="overflow-y-auto px-4 py-3">
          <div class="mb-3 font-[var(--font-mono)] text-[12px] leading-relaxed text-[var(--color-text-faint)]">
            {selectedSegs
              .map((i) => segments.find((s) => s.index === i))
              .filter((s): s is DocSegment => !!s)
              .map((s) => segTitle(s))
              .join('、')}
          </div>
          {@render scopePicker(
            batchKind,
            batchAgents,
            (k) => (batchKind = k),
            (id) => (batchAgents = toggleIn(batchAgents, id)),
          )}
          {#if batchError}
            <div class="mt-2 whitespace-pre-wrap text-[12px] text-[var(--color-danger)]">
              {batchError}
            </div>
          {/if}
          <div class="mt-2 text-[11px] text-[var(--color-text-faint)]">
            只改这几段的适用范围，正文不变。
          </div>
        </div>
        <div
          class="flex flex-wrap items-center gap-2 border-t border-[var(--color-border)] px-4 py-3"
        >
          <Button size="sm" variant="primary" onclick={applyBatchScope} disabled={segBusy}>
            {segBusy ? '应用中…' : '应用到所选'}
          </Button>
          <Button size="sm" variant="ghost" onclick={() => (batchOpen = false)} disabled={segBusy}>
            取消
          </Button>
        </div>
      </div>
    </div>
  {/if}
</div>

{#if loading}
  <div class="flex flex-col gap-2">
    {#each Array(6) as _}
      <div class="h-9 animate-pulse rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)]"></div>
    {/each}
  </div>
{:else if mappings.length === 0}
  <div
    class="rounded-[var(--radius-lg)] border border-dashed border-[var(--color-border-strong)] py-12 text-center text-[13px] text-[var(--color-text-faint)]"
  >
    没有可用的映射。检查 ~/.agents/agentcenter.toml 是否存在。
  </div>
{:else}
  <div class="overflow-hidden rounded-[var(--radius-lg)] border border-[var(--color-border)]">
    <table class="w-full border-collapse text-[13px]">
      <thead>
        <tr
          class="border-b border-[var(--color-border)] text-left text-[11px] uppercase tracking-wider text-[var(--color-text-faint)]"
        >
          <th class="px-4 py-2.5 font-medium">Agent</th>
          <th class="px-4 py-2.5 font-medium">母版</th>
          <th class="px-4 py-2.5 font-medium">目标文件</th>
          <th class="px-4 py-2.5 font-medium">链接方式</th>
          <th class="px-4 py-2.5 font-medium">状态</th>
          <th class="px-4 py-2.5"></th>
        </tr>
      </thead>
      <tbody>
        {#each mappings as m (m.agent)}
          {@const h = healthLabel(m)}
          <!-- 行高统一固定 60px：状态备注只占一行（太长截断，title 可看全文），
               免得有备注的行比别人高一截 -->
          <tr
            class="h-[60px] align-middle border-b border-[var(--color-border)] last:border-0 hover:bg-[var(--color-bg-subtle)]"
          >
            <td class="whitespace-nowrap px-4 py-2">{m.label}</td>
            <td class="px-4 py-2 font-[var(--font-mono)] text-[12px] text-[var(--color-text-muted)]">
              {m.source}
            </td>
            <td class="px-4 py-2 font-[var(--font-mono)] text-[12px] text-[var(--color-text-muted)]">
              {m.target}
            </td>
            <td class="whitespace-nowrap px-4 py-2">
              {kindLabel(m.actual)}
              {#if m.mode !== 'auto' && m.actual && m.mode !== m.actual}
                <Badge class="ml-1">配置要求 {kindLabel(m.mode)}</Badge>
              {/if}
            </td>
            <td class="max-w-[360px] px-4 py-2">
              <Badge tone={h.tone}>{h.text}</Badge>
              {#if m.note}
                <div
                  class="mt-0.5 truncate text-[11px] leading-tight text-[var(--color-text-faint)]"
                  title={m.note}
                >
                  {m.note}
                </div>
              {/if}
            </td>
            <td class="whitespace-nowrap px-4 py-2 text-right">
              <div class="flex items-center justify-end gap-1.5">
                {#if m.disabled}
                  <Button size="sm" onclick={() => restoreMapping(m)} disabled={busy !== null}>
                    {busy === m.agent ? '恢复中…' : '恢复映射'}
                  </Button>
                {:else}
                  {#if m.installed && m.health !== 'ok'}
                    <Button size="sm" onclick={() => repair(m.agent)} disabled={busy !== null}>
                      {busy === m.agent ? '修复中…' : '修复'}
                    </Button>
                  {/if}
                  {#if m.installed}
                    <Button
                      size="sm"
                      variant="ghost"
                      onclick={() => cancelMapping(m)}
                      disabled={busy !== null}
                      title="删除这个 agent 目录里的链接，并让后续同步跳过它"
                    >
                      取消映射
                    </Button>
                  {/if}
                {/if}
              </div>
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>
{/if}

{#if log}
  <div class="mt-4">
    <Log text={log} />
  </div>
{/if}
