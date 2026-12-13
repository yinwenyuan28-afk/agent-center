<script lang="ts">
  /**
   * Skills 页：中心库清单 + 标签分类 + 散落副本收集。
   *
   * 标签是外部索引，不写进 skill 目录 —— 那 6 个由 npx skills 管理的 skill
   * 一旦目录内被改动，下次 update 就会冲突。
   */
  import { onMount } from 'svelte';
  import {
    Search, Plus, X, RefreshCw, FolderInput, Link2,
    Globe, CirclePause, UserRoundCheck, UserRoundMinus,
  } from '@lucide/svelte';
  import {
    applyOrphanAction,
    collectSkills,
    listSkillMappings,
    listSkills,
    setSkillScope,
    skillAgents,
    scanOrphans,
    setSkillTags,
    syncSkillMappings,
  } from '../lib/ipc';
  import type {
    OrphanAction,
    OrphanActionResult,
    OrphanSkill,
    Skill,
    SkillMappingView,
  } from '../lib/types';
  import PageHead from '../lib/components/PageHead.svelte';
  import Button from '../lib/components/Button.svelte';
  import Badge from '../lib/components/Badge.svelte';
  import Log from '../lib/components/Log.svelte';
  import { cn } from '../lib/utils';

  let skills = $state<Skill[]>([]);
  let orphans = $state<OrphanSkill[]>([]);
  let views = $state<SkillMappingView[]>([]);
  let agents = $state<string[]>([]);
  let error = $state('');
  let loading = $state(true);
  let filter = $state('');
  /** 标签筛选。'__untagged__' 是特殊值，表示只看没有标签的。 */
  let activeTag = $state<string | null>(null);
  /** 来源筛选：all 全部 / third 第三方受管 / local 本地自建。 */
  let origin = $state<'all' | 'third' | 'local'>('all');
  const ranges = { common: '通用', allow: '白名单', exclude: '黑名单', disabled: '停用' } as const;
  type Scope = keyof typeof ranges;
  // 图标和文字同时表达范围，颜色沿用应用的浅色、深色主题。
  const scopeStyles = {
    common: { icon: Globe, tone: 'text-[var(--color-ok)] bg-[var(--color-ok-bg)]' },
    allow: { icon: UserRoundCheck, tone: 'text-[var(--color-info)] bg-[var(--color-info-bg)]' },
    exclude: { icon: UserRoundMinus, tone: 'text-[var(--color-warn)] bg-[var(--color-warn-bg)]' },
    disabled: { icon: CirclePause, tone: 'text-[var(--color-text-muted)] bg-[var(--color-bg-muted)]' },
  } as const;
  /** 范围筛选：all 全部 / enabled 非停用（只看未停用的）/ 通用、白名单、黑名单、停用四种具体范围。 */
  let scope = $state<'all' | 'enabled' | Scope>('all');
  let selected = $state<Skill | null>(null);
  let pending = $state<Scope>('common');
  let ids = $state<string[]>([]);
  let dialog: HTMLDialogElement;
  let preview = $state<string[]>([]);
  let saving = $state(false);
  let saveError = $state('');
  const needsList = $derived(pending === 'allow' || pending === 'exclude');
  const choices = Object.keys(ranges) as Scope[];

  /** 由互斥配置推导范围，筛选、列表、编辑使用相同的判断。 */
  function range(s: Skill): Scope {
    return s.disabled ? 'disabled' : s.agents.length ? 'allow' : s.exclude.length ? 'exclude' : 'common';
  }

  let log = $state('');
  let editing = $state<string | null>(null);
  let draftTag = $state('');

  // ---- 散落 skill 处置对话框 ----
  /** 对话框是否打开。打开时列表来自最近一次扫描。 */
  let showOrphans = $state(false);
  /** 正在处理的那条（按完整路径区分，同一个 skill 名可能在多处出现）。 */
  let orphanBusy = $state<string | null>(null);
  /** 本次对话框里已经执行过的处置，逐条显示。 */
  let orphanResults = $state<OrphanActionResult[]>([]);
  /** 一键处理（按关系套固定策略）是否在执行。 */
  let collecting = $state(false);

  let syncing = $state(false);

  /** 未分类的哨兵值。用不可能出现在真实标签里的字符串，避免与用户标签撞名。 */
  const UNTAGGED = '__untagged__';

  /** 所有出现过的标签，按出现次数降序，常用的排前面。 */
  const allTags = $derived.by(() => {
    const counts = new Map<string, number>();
    for (const s of skills) {
      for (const t of s.tags) counts.set(t, (counts.get(t) ?? 0) + 1);
    }
    return [...counts.entries()].sort((a, b) => b[1] - a[1]).map(([t]) => t);
  });

  /** 没有任何标签的 skill 数量，用于决定「未分类」筛选项是否显示。 */
  const untaggedCount = $derived(skills.filter((s) => s.tags.length === 0).length);

  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    return skills.filter((s) => {
      // 非停用：只排除已停用的，其余筛选（标签、来源、关键词）照常叠加
      if (scope === 'enabled' && s.disabled) return false;
      if (scope !== 'all' && scope !== 'enabled' && range(s) !== scope) return false;
      // 来源筛选
      if (origin === 'third' && !s.managed) return false;
      if (origin === 'local' && s.managed) return false;
      // 标签筛选
      if (activeTag === UNTAGGED) {
        if (s.tags.length > 0) return false;
      } else if (activeTag && !s.tags.includes(activeTag)) {
        return false;
      }
      // 关键词
      if (!q) return true;
      return s.name.toLowerCase().includes(q) || s.description.toLowerCase().includes(q);
    });
  });

  async function load() {
    loading = true;
    try {
      skills = await listSkills();
      orphans = await scanOrphans();
      views = await listSkillMappings();
      agents = await skillAgents();
      error = "";
    } catch (e) {
      error = `读取失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      loading = false;
    }
  }

  async function addTag(name: string) {
    const t = draftTag.trim();
    if (!t) {
      editing = null;
      return;
    }
    const skill = skills.find((s) => s.name === name);
    if (!skill || skill.tags.includes(t)) {
      draftTag = '';
      editing = null;
      return;
    }
    const next = [...skill.tags, t];
    try {
      await setSkillTags(name, next);
      skills = skills.map((s) => (s.name === name ? { ...s, tags: next } : s));
    } catch (e) {
      log = `改标签失败：${e instanceof Error ? e.message : String(e)}`;
    }
    draftTag = '';
    editing = null;
  }

  async function removeTag(name: string, tag: string) {
    const skill = skills.find((s) => s.name === name);
    if (!skill) return;
    const next = skill.tags.filter((t) => t !== tag);
    try {
      await setSkillTags(name, next);
      skills = skills.map((s) => (s.name === name ? { ...s, tags: next } : s));
      // 如果当前筛选的标签已经没人用了，退回「全部」
      if (activeTag === tag && !skills.some((s) => s.tags.includes(tag))) activeTag = null;
    } catch (e) {
      log = `改标签失败：${e instanceof Error ? e.message : String(e)}`;
    }
  }

  /**
   * 一键收集：按关系套固定策略批量处理。
   *
   * 只处理「中心库没有」和「内容相同」两类 —— 冲突和坏链接必须人看着决定，
   * 工具替用户选哪一份风险太大。所以这里先确认再执行。
   */
  async function collectAll() {
    const importable = orphans.filter((o) => o.relation === 'unique').length;
    const dedupable = orphans.filter((o) => o.relation === 'identical').length;
    const skipped = orphans.length - importable - dedupable;

    const ok = confirm(
      `按关系批量处理散落 skill？\n\n` +
        `· 移入中心库：${importable} 个（中心库没有的自建 skill）\n` +
        `· 备份副本并同步：${dedupable} 个（内容与中心库相同）\n` +
        (skipped > 0 ? `· 不动：${skipped} 个（冲突或坏链接，需要你逐条决定）\n` : '') +
        `\n取消后可在当前列表逐条处理。`,
    );
    if (!ok) return;

    collecting = true;
    try {
      await collectSkills(true);
      log = '收集完成';
    } catch (e) {
      log = `收集失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      // 批量操作只从扫描弹窗发起。load 已重扫磁盘，部分成功时也要刷新列表。
      await load();
      collecting = false;
    }
  }

  /** 重新扫描散落 skill，用于对话框打开状态下刷新清单。 */
  async function rescanOrphans() {
    orphanBusy = 'rescan';
    try {
      orphans = await scanOrphans();
      orphanResults = [];
    } catch (e) {
      log = `扫描失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      orphanBusy = null;
    }
  }

  /** 打开散落清单对话框，先重新扫一遍，避免显示上次的旧结果。 */
  async function openOrphansDialog() {
    showOrphans = true;
    orphanResults = [];
    await rescanOrphans();
  }

  /** 对一条散落 skill 执行用户选定的处置。 */
  async function handleOrphan(o: OrphanSkill, action: OrphanAction) {
    // 每个选项都会动磁盘，先确认。文案里写清后果，避免用户误点
    if (!confirm(confirmText(o, action))) return;

    orphanBusy = o.path;
    try {
      const r = await applyOrphanAction(o.path, action);
      orphanResults = [...orphanResults, r];
      if (r.ok) {
        // 成功后立刻从清单里移除，不用整表重扫
        orphans = orphans.filter((x) => x.path !== o.path);
        // 移入中心库 / 标记专用都会让中心库和专用记录多一条，两张表都要刷新
        skills = await listSkills();
        views = await listSkillMappings();
      }
    } catch (e) {
      orphanResults = [
        ...orphanResults,
        {
          name: o.name,
          path: o.path,
          action,
          ok: false,
          message: e instanceof Error ? e.message : String(e),
        },
      ];
    } finally {
      orphanBusy = null;
    }
  }

  /** 关系 → 展示用的徽标文案与颜色。 */
  function relationBadge(rel: OrphanSkill['relation']): {
    text: string;
    tone: 'ok' | 'warn' | 'danger' | 'info' | 'plain';
  } {
    switch (rel) {
      case 'unique':
        return { text: '中心库没有', tone: 'info' };
      case 'identical':
        return { text: '内容相同', tone: 'ok' };
      case 'conflict':
        return { text: '同名不同内容', tone: 'warn' };
      default:
        return { text: '坏链接', tone: 'danger' };
    }
  }

  /** 每种关系可用的处置按钮。delete 在所有关系里都可用。 */
  function actionsFor(o: OrphanSkill): {
    action: OrphanAction;
    label: string;
    hint: string;
    variant: 'primary' | 'outline' | 'ghost' | 'danger';
  }[] {
    switch (o.relation) {
      case 'unique':
        return [
          {
            action: 'import',
            label: '移入中心库',
            hint: '移入统一原件库，默认挂载给所有已安装的受管 agent',
            variant: 'primary',
          },
          // 只有知道属于哪个 agent 才能标记专用 —— 需要确定白名单
          ...(o.agent
            ? [
                {
                  action: 'privatize' as OrphanAction,
                  label: `标记为 ${o.agent} 专用`,
                  hint: '移入统一原件库，仅挂载给当前 agent',
                  variant: 'outline' as const,
                },
              ]
            : []),
          {
            action: 'delete',
            label: '移至备份',
            hint: '移动到备份，不建链接',
            variant: 'danger',
          },
        ];
      case 'identical':
        return [
          {
            action: 'dedupe',
            label: '备份副本并同步',
            hint: '中心库那份内容相同，备份这份，按使用范围同步链接指向中心库',
            variant: 'primary',
          },
          {
            action: 'delete',
            label: '移至备份',
            hint: '移动到备份，不建链接',
            variant: 'danger',
          },
        ];
      case 'conflict':
        return [
          {
            action: 'take-orphan',
            label: '采用散落版',
            hint: '用这一份覆盖中心库（旧版会先备份），按使用范围同步链接',
            variant: 'primary',
          },
          {
            action: 'take-shared',
            label: '采用中心库版',
            hint: '保留中心库那份，备份这份，按使用范围同步链接',
            variant: 'outline',
          },
          {
            action: 'delete',
            label: '移至备份',
            hint: '移动到备份，不建链接',
            variant: 'danger',
          },
        ];
      default:
        return [
          {
            action: 'remove-link',
            label: '删除坏链接',
            hint: '只删这个失效的链接文件，不碰任何真实内容',
            variant: 'primary',
          },
        ];
    }
  }

  /** 处置前的确认文案。会动磁盘的操作都要说清后果。 */
  function confirmText(o: OrphanSkill, action: OrphanAction): string {
    const where = `${o.location} 下的 ${o.name}`;
    switch (action) {
      case 'import':
        return `将 ${where} 收入原件库，并按通用范围挂载到所有已安装的受管 agent？`;
      case 'privatize':
        return `将 ${where} 收入原件库并仅挂载给 ${o.agent}？`;
      case 'dedupe':
      case 'take-shared':
        return `将 ${where} 移至备份，采用原件库版本并按使用范围同步？`;
      case 'take-orphan':
        return `采用 ${where} 并按使用范围同步？原件库旧版会先移至备份。`;
      case 'delete':
        return `将 ${where} 移至备份，不建链接？`;
      default:
        return `删除 ${where} 这个坏链接？\n\n只删链接文件本身，不碰任何真实内容。`;
    }
  }

  /** 打开指定 skill 的草稿，取消时不修改磁盘和列表。 */
  function editScope(s: Skill) {
    preview = [];
    selected = s;
    pending = range(s);
    ids = [...s.agents, ...s.exclude];
    saveError = '';
    dialog.showModal();
  }

  /** 提交范围并刷新链接详情，失败保留草稿。 */
  async function saveScope() {
    if (!selected || saving) return;
    saving = true;
    try {
      log = await setSkillScope(selected.name, pending, needsList ? [...ids] : []);
      dialog.close();
      await load();
    } catch (e) {
      saveError = String(e);
    } finally {
      saving = false;
    }
  }

  /** 首次点击显示完整预览，只有明确执行才迁移旧目录并增删链接。 */
  async function synchronize(dryRun: boolean) {
    syncing = true;
    try {
      const lines = await syncSkillMappings(dryRun);
      preview = dryRun && lines[0] !== '无需变更' ? lines : [];
      log = preview.length ? '' : lines.join('\n');
      if (!dryRun) await load();
    } catch (e) {
      log = String(e);
      preview = [];
      if (!dryRun) await load();
    } finally {
      syncing = false;
    }
  }

  function kb(n: number): string {
    return n < 1024 ? `${n} B` : `${(n / 1024).toFixed(1)} KB`;
  }

  onMount(load);
</script>

<PageHead title="Skills">原件保存在 ~/.agents/skills-library。点击「范围」列可指定使用它的 agent。</PageHead>

<div class="mb-3 flex flex-wrap items-center gap-2">
  <div class="relative">
    <Search
      size={14}
      class="pointer-events-none absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--color-text-faint)]"
    />
    <input
      class="h-9 w-[240px] rounded-[var(--radius-md)] border border-[var(--color-border-strong)] bg-[var(--color-bg)] pl-8 pr-3 text-[13px] text-[var(--color-text)] placeholder:text-[var(--color-text-faint)] focus:border-transparent focus:outline-2 focus:outline-[var(--color-accent)]"
      placeholder="搜索名称或描述"
      bind:value={filter}
    />
  </div>
  <span class="flex-1"></span>
  <Button onclick={() => synchronize(true)} disabled={loading || syncing}>
    <Link2 size={14} />{syncing ? '处理中…' : '预览同步'}
  </Button>
  <Button onclick={openOrphansDialog} disabled={loading || syncing || collecting}>
    <FolderInput size={14} />
    扫描散落 skill
    {#if orphans.length > 0}
      <Badge tone="warn" title="已发现的散落副本">{orphans.length}</Badge>
    {/if}
  </Button>
</div>

{#if preview.length}
  <div class="mb-4 rounded-[var(--radius-md)] border border-[var(--color-border)] p-3">
    <p class="mb-2 text-sm">将执行 {preview.length} 项变更。旧收藏会保持停用，旧专用项保留白名单。</p>
    <Log text={preview.join('\n')} />
    <div class="mt-2 flex justify-end gap-2">
      <Button disabled={syncing} onclick={() => preview = []}>取消</Button>
      <Button variant="primary" disabled={syncing} onclick={() => synchronize(false)}>同步原件与链接</Button>
    </div>
  </div>
{/if}
{#if log}<div class="mb-3" aria-live="polite"><Log text={log} /></div>{/if}
{#if error}
  <div role="alert" class="mb-3 text-sm text-[var(--color-danger)]">{error} <Button onclick={load}>重试</Button></div>
{/if}

{#if allTags.length > 0 || untaggedCount > 0}
  <div class="mb-2 flex flex-wrap gap-1.5">
    <button
      class={cn(
        'rounded-full px-2.5 py-0.5 text-[11px] transition-colors',
        activeTag === null
          ? 'bg-[var(--color-text)] text-[var(--color-bg)]'
          : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
      )}
      onclick={() => (activeTag = null)}
    >
      全部
    </button>
    {#each allTags as t (t)}
      <button
        class={cn(
          'rounded-full px-2.5 py-0.5 text-[11px] transition-colors',
          activeTag === t
            ? 'bg-[var(--color-text)] text-[var(--color-bg)]'
            : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
        )}
        onclick={() => (activeTag = t)}
      >
        {t}
      </button>
    {/each}
    {#if untaggedCount > 0}
      <button
        class={cn(
          'rounded-full px-2.5 py-0.5 text-[11px] transition-colors',
          activeTag === UNTAGGED
            ? 'bg-[var(--color-text)] text-[var(--color-bg)]'
            : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
        )}
        onclick={() => (activeTag = UNTAGGED)}
      >
        未分类 {untaggedCount}
      </button>
    {/if}
  </div>
{/if}

<div class="mb-2 flex flex-wrap items-center gap-1.5">
  <span class="mr-1 text-[11px] text-[var(--color-text-faint)]">范围</span>
  {#each (['all', 'enabled', ...choices] as const) as val (val)}
    {@const label = val === 'all' ? '全部' : val === 'enabled' ? '非停用 ' + skills.filter((s) => !s.disabled).length : ranges[val] + ' ' + skills.filter((s) => range(s) === val).length}
    <button
      class={cn(
        'rounded-full px-2.5 py-0.5 text-[11px] transition-colors',
        scope === val
          ? 'bg-[var(--color-text)] text-[var(--color-bg)]'
          : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
      )}
      onclick={() => (scope = val)}
    >
      {label}
    </button>
  {/each}
</div>

<!-- 来源筛选：区分 npx skills 装的第三方和自己写的 -->
<div class="mb-4 flex flex-wrap items-center gap-1.5">
  <span class="mr-1 text-[11px] text-[var(--color-text-faint)]">来源</span>
  {#each [['all', '全部'], ['third', '第三方'], ['local', '本地自建']] as const as [val, label] (val)}
    <button
      class={cn(
        'rounded-full px-2.5 py-0.5 text-[11px] transition-colors',
        origin === val
          ? 'bg-[var(--color-text)] text-[var(--color-bg)]'
          : 'bg-[var(--color-bg-muted)] text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)]',
      )}
      onclick={() => (origin = val)}
    >
      {label}
    </button>
  {/each}
  <span class="flex-1"></span>
  <span class="text-[11px] text-[var(--color-text-faint)]">显示 {shown.length} / {skills.length}</span>
</div>

{#if loading}
  <div class="flex flex-col gap-2">
    {#each Array(8) as _}
      <div class="h-9 animate-pulse rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)]"></div>
    {/each}
  </div>
{:else}
  <div class="overflow-x-auto rounded-[var(--radius-lg)] border border-[var(--color-border)]">
    <!-- table-fixed + 列宽：不加这个的话，长描述会把整张表撑宽，
         再配合 line-clamp 才能真正把行高压住 -->
    <table class="w-full min-w-[900px] table-fixed border-collapse text-[13px]">
      <thead>
        <tr
          class="border-b border-[var(--color-border)] text-left text-[11px] uppercase tracking-wider text-[var(--color-text-faint)]"
        >
          <th class="w-[17%] px-4 py-2.5 font-medium">名称</th>
          <th class="w-[166px] px-4 py-2.5 font-medium">范围</th>
          <th class="w-[23%] px-4 py-2.5 font-medium">说明</th>
          <th class="px-4 py-2.5 font-medium">标签</th>
          <th class="w-[13%] px-4 py-2.5 font-medium">来源</th>
          <th class="w-[6%] px-4 py-2.5 text-right font-medium">文件</th>
          <!-- 大小列要给足宽度。"62.2 KB" 在 5% 宽度下会被折成两行，
               而 Windows 上常见大 skill（minimax-docx 1.5MB）需要更多空间 -->
          <th class="w-[8%] px-4 py-2.5 text-right font-medium whitespace-nowrap">大小</th>
        </tr>
      </thead>
      <tbody>
        {#each shown as s (s.name)}
          {@const kind = range(s)}
          {@const { icon: ScopeIcon, tone } = scopeStyles[kind]}
          {@const members = kind === 'allow' ? s.agents : s.exclude}
          {@const summary = [ranges[kind], ...members].join(' · ')}
          <tr class="border-b border-[var(--color-border)] last:border-0 hover:bg-[var(--color-bg-subtle)]">
            <td class="break-all px-4 py-2.5">
              <span class="font-[var(--font-mono)] text-[12px]">{s.name}</span>
              {#if s.managed}
                <Badge tone="info" class="ml-1.5">受管</Badge>
              {/if}
            </td>
            <td class="py-2.5 pr-2 pl-4">
              <button
                class="group flex h-7 max-w-full cursor-pointer items-center gap-1.5 rounded-[var(--radius-sm)] text-xs disabled:cursor-wait"
                onclick={() => editScope(s)}
                disabled={syncing}
                aria-haspopup="dialog"
                aria-label={`修改 ${s.name} 的使用范围，当前为${summary}`}
                title={`${summary}，点击修改使用范围`}
              >
                <span class={cn(
                  'inline-flex h-6 shrink-0 items-center gap-1 rounded-[var(--radius-sm)] px-2 font-medium transition-shadow group-hover:ring-1 group-hover:ring-current/40',
                  tone,
                )}>
                  <ScopeIcon size={13} aria-hidden="true" />
                  {ranges[kind]}
                </span>
                {#if members.length}
                  <span class="truncate text-[var(--color-text-muted)] group-hover:text-[var(--color-text)]">{members[0]}</span>
                  {#if members.length > 1}
                    <span class="shrink-0 text-[11px] text-[var(--color-text-muted)]">+{members.length - 1}</span>
                  {/if}
                {/if}
              </button>
              {#if s.linkState !== 'ok'}
                <span class="block text-[11px] text-[var(--color-warn)]">待同步</span>
              {/if}
            </td>
            <td class="px-4 py-2.5 text-[var(--color-text-muted)]">
              <!-- 描述最长有 900 多字符，必须截断。两行截断 + 悬停看全文。
                   长英文单词不含空格时也要能断行，否则会把列撑宽。 -->
              <div
                class="line-clamp-2 max-w-[32ch] break-words text-[12px] leading-snug"
                title={s.description}
              >
                {s.description || '—'}
              </div>
            </td>
            <td class="min-w-[150px] px-4 py-2.5">
              <div class="flex flex-wrap items-center gap-1">
                {#each s.tags as t (t)}
                  <span
                    class="inline-flex items-center gap-0.5 rounded-[var(--radius-sm)] bg-[var(--color-info-bg)] px-1.5 py-0.5 text-[11px] text-[var(--color-info)]"
                  >
                    {t}
                    <button
                      class="opacity-50 hover:opacity-100"
                      title="移除标签"
                      aria-label={`从 ${s.name} 移除标签 ${t}`}
                      onclick={() => removeTag(s.name, t)}
                    >
                      <X size={10} />
                    </button>
                  </span>
                {/each}
                {#if editing === s.name}
                  <input
                    class="w-[54px] border-none bg-transparent text-[11px] text-[var(--color-text)] outline-none placeholder:text-[var(--color-text-faint)]"
                    bind:value={draftTag}
                    placeholder="标签"
                    onkeydown={(e) => {
                      if (e.key === 'Enter') addTag(s.name);
                      if (e.key === 'Escape') {
                        editing = null;
                        draftTag = '';
                      }
                    }}
                    onblur={() => addTag(s.name)}
                  />
                {:else}
                  <button
                    class="rounded-[var(--radius-sm)] px-1 text-[var(--color-text-faint)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]"
                    title="添加标签"
                    aria-label={`为 ${s.name} 添加标签`}
                    onclick={() => {
                      editing = s.name;
                      draftTag = '';
                    }}
                  >
                    <Plus size={11} />
                  </button>
                {/if}
              </div>
            </td>
            <td class="max-w-[22ch] px-4 py-2.5 font-[var(--font-mono)] text-[11px] text-[var(--color-text-muted)]">
              {s.source ?? '—'}
            </td>
            <td class="px-4 py-2.5 text-right tabular-nums whitespace-nowrap">{s.fileCount}</td>
            <td class="px-4 py-2.5 text-right tabular-nums whitespace-nowrap">{kb(s.sizeBytes)}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  </div>

  {#if !error && shown.length === 0}
    <div class="py-12 text-center text-[13px] text-[var(--color-text-faint)]">没有匹配的 skill。</div>
  {/if}
{/if}

<dialog bind:this={dialog} oncancel={(e) => { if (saving) e.preventDefault(); }}
  class="m-auto max-h-[85vh] w-[min(520px,92vw)] rounded-[var(--radius-lg)] border border-[var(--color-border)] bg-[var(--color-bg)] p-5 text-sm text-[var(--color-text)] backdrop:bg-black/40">
  {#if selected}
    {@const view = views.find((m) => m.skill === selected?.name)}
    <h2 class="break-all text-base font-semibold">{selected.name} · 使用范围</h2>
    <p class="mt-1 break-all text-xs text-[var(--color-text-muted)]">{selected.storePath}</p>
    <fieldset disabled={saving} class="my-4 flex flex-wrap gap-3">
      {#each choices as key}
        <label><input type="radio" value={key} bind:group={pending} onchange={() => ids = []} /> {ranges[key]}</label>
      {/each}
    </fieldset>
    {#if needsList}
      <p>{pending === 'allow' ? '仅挂载到选中的 agent' : '排除选中的 agent'}（已选 {ids.length}）</p>
      <div class="mt-2 grid grid-cols-2 gap-2 sm:grid-cols-3">
        {#each agents as id}
          <label><input type="checkbox" value={id} bind:group={ids} disabled={saving} /> {id}</label>
        {/each}
      </div>
    {:else}
      <p>{pending === 'common' ? '同步到所有已安装的受管 agent。' : '保留原件，撤销所有受管链接。'}</p>
    {/if}
    {#if view?.links.length}
      <details class="mt-4 text-xs text-[var(--color-text-muted)]">
        <summary class="cursor-pointer">当前链接（{view.links.length}）</summary>
        {#each view.links as l}
          <p class="mt-1 break-all">{l.path} · {l.note ?? l.actual ?? l.state}</p>
        {/each}
      </details>
    {/if}
    {#if saveError}<p role="alert" class="mt-3 text-[var(--color-danger)]">{saveError}</p>{/if}
    <div class="mt-5 flex justify-end gap-2">
      <Button disabled={saving} onclick={() => dialog.close()}>取消</Button>
      <Button variant="primary" disabled={saving || (needsList && !ids.length)} onclick={saveScope}>
        {saving ? '保存中…' : '保存并同步'}
      </Button>
    </div>
  {/if}
</dialog>

{#if showOrphans}
  <div
    class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
    role="dialog"
    tabindex="-1"
    aria-modal="true"
    aria-labelledby="orphans-title"
    onclick={(e) => {
      if (e.target === e.currentTarget && !orphanBusy) showOrphans = false;
    }}
    onkeydown={(e) => {
      if (e.key === 'Escape' && !orphanBusy) showOrphans = false;
    }}
  >
    <div
      class="flex max-h-[min(880px,calc(100vh-2rem))] w-full max-w-4xl flex-col overflow-hidden rounded-[var(--radius-lg)] border border-[var(--color-border-strong)] bg-[var(--color-bg)] shadow-lg"
    >
      <div class="border-b border-[var(--color-border)] px-5 py-4">
        <div class="flex items-start gap-3">
          <div class="min-w-0 flex-1">
            <h2 id="orphans-title" class="text-[15px] font-semibold text-[var(--color-text)]">
              散落 skill 处置
            </h2>
            <p class="mt-1 text-[12px] text-[var(--color-text-muted)]">
              下面这些 skill 躺在各个 agent 自己的目录里。
              原件统一移入 ~/.agents/skills-library，通用项按默认规则挂载，专用项只挂载给指定 agent。
            </p>
          </div>
          <Button
            size="sm"
            variant="ghost"
            onclick={rescanOrphans}
            disabled={orphanBusy !== null}
          >
            <RefreshCw size={13} />
            {orphanBusy === 'rescan' ? '扫描中…' : '重新扫描'}
          </Button>
        </div>
      </div>

      <div class="min-h-0 flex-1 overflow-y-auto px-5 py-4">
        {#if orphanBusy === 'rescan'}
          <div class="flex flex-col gap-2">
            {#each Array(4) as _}
              <div class="h-14 animate-pulse rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)]"></div>
            {/each}
          </div>
        {:else if orphans.length === 0}
          <div class="py-12 text-center text-[13px] text-[var(--color-text-faint)]">
            没有散落的 skill。<br />
            <span class="text-[12px]">
              各 agent 的 skills 目录里只有链接或空目录时，这里就是空的。
            </span>
          </div>
        {:else}
          <div class="flex flex-col gap-2">
            {#each orphans as o (o.path)}
              {@const rel = relationBadge(o.relation)}
              <div class="rounded-[var(--radius-md)] border border-[var(--color-border)] p-3">
                <div class="flex flex-wrap items-center gap-2">
                  <span class="font-[var(--font-mono)] text-[13px] text-[var(--color-text)]">
                    {o.name}
                  </span>
                  <Badge tone={rel.tone}>{rel.text}</Badge>
                  {#if o.fileCount > 0}
                    <span class="text-[11px] text-[var(--color-text-faint)]">
                      {o.fileCount} 个文件 · {kb(o.sizeBytes)}
                    </span>
                  {/if}
                  <span class="flex-1"></span>
                  <span
                    class="font-[var(--font-mono)] text-[11px] text-[var(--color-text-faint)]"
                    title={o.path}
                  >
                    {o.location}
                  </span>
                </div>

                {#if o.description}
                  <div class="mt-1.5 line-clamp-2 break-words text-[12px] leading-snug text-[var(--color-text-muted)]" title={o.description}>
                    {o.description}
                  </div>
                {/if}

                <div class="mt-2 flex flex-wrap items-center gap-1.5">
                  {#each actionsFor(o) as a (a.action)}
                    <Button
                      size="sm"
                      variant={a.variant}
                      title={a.hint}
                      disabled={orphanBusy !== null}
                      onclick={() => handleOrphan(o, a.action)}
                    >
                      {orphanBusy === o.path ? '处理中…' : a.label}
                    </Button>
                  {/each}
                </div>
              </div>
            {/each}
          </div>
        {/if}

        {#if orphanResults.length > 0}
          <div class="mt-4 rounded-[var(--radius-md)] border border-[var(--color-border)] p-3">
            <h3 class="mb-2 text-[12px] font-medium text-[var(--color-text)]">本次处置记录</h3>
            <div class="flex flex-col gap-1">
              {#each orphanResults as r, i (i)}
                <div class="flex items-start gap-2 text-[12px] leading-snug">
                  <Badge tone={r.ok ? 'ok' : 'danger'}>{r.ok ? '成功' : '失败'}</Badge>
                  <span class="font-[var(--font-mono)] text-[11px]">{r.name}</span>
                  <span class="min-w-0 flex-1 break-words text-[var(--color-text-muted)]">
                    {r.message}
                  </span>
                </div>
              {/each}
            </div>
          </div>
        {/if}
      </div>

      <div class="flex items-center gap-2 border-t border-[var(--color-border)] px-5 py-3">
        <span class="text-[11px] text-[var(--color-text-faint)]">
          「一键收集」只处理中心库没有的和内容相同的；冲突要在这里逐条选。
        </span>
        <span class="flex-1"></span>
        <Button variant="ghost" onclick={() => (showOrphans = false)} disabled={orphanBusy !== null}>
          关闭
        </Button>
        <Button
          variant="primary"
          onclick={collectAll}
          disabled={orphanBusy !== null || collecting || orphans.length === 0}
        >
          {collecting ? '处理中…' : '一键收集可自动处理的'}
        </Button>
      </div>
    </div>
  </div>
{/if}
