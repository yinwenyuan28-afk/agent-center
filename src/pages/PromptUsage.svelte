<script lang="ts">
  /**
   * 系统提示词占用分析页。
   *
   * 回答一个问题：每个 agent 冷启动时，系统提示词里塞了哪些东西、各占多少 token。
   *
   * ## 三个口径（页面上明示，避免误读）
   *
   * - 指令文档：该 agent 最终读到的文件全文（通用 + 专用合成后）。
   * - Skill：只算常驻部分（name + description）。SKILL.md 全文是任务
   *   触发时才读进来，不计入合计，只在展开行里给出来。
   * - MCP：默认只算本地配置文字的估算（不含工具定义，本地文件里没有）。
   *   点单条「探测」才会真启动 stdio server 或请求远程 http 的 tools/list，
   *   拿到后该行的 token 换成工具定义估算，并列出每个工具的明细；旧式 sse 暂不支持。
   *
   * token 数是估算（公式见报告页首的 method），用来横向对比谁胖，不对账。
   */
  import { onMount } from 'svelte';
  import { ChevronDown, RefreshCw, Radar } from '@lucide/svelte';
  import { promptMcpProbe, promptUsageReport } from '../lib/ipc';
  import type {
    PromptAgentUsage,
    PromptMcpUsage,
    PromptUsageReport,
  } from '../lib/types';
  import PageHead from '../lib/components/PageHead.svelte';
  import Button from '../lib/components/Button.svelte';
  import Badge from '../lib/components/Badge.svelte';
  import Tip from '../lib/components/Tip.svelte';

  let report = $state<PromptUsageReport | null>(null);
  let loading = $state(true);
  let error = $state('');

  /** 哪些 agent 卡片展开。默认展开第一个（合计最高的），其余收起。 */
  let openAgents = $state<Set<string>>(new Set());
  /** 展开了全文/工具明细的行，key = `${agent}:${kind}:${id}`。 */
  let openRows = $state<Set<string>>(new Set());
  /** 正在探测的 MCP server id。同一时间只探一条，避免子进程一起跑。 */
  let probingId = $state<string | null>(null);
  /** 探测结果提示，显示在对应行下。 */
  let probeNotice = $state<Record<string, string>>({});

  // ---- 卡片排序：纯显示偏好，存 localStorage，不写母版 ----
  /** localStorage 里保存的 agent 顺序。空数组表示默认按合计从高到低。 */
  let agentOrder = $state<string[]>([]);
  /** 正在被拖动的 agent，以及指针当前拖到的卡片；用于高亮反馈。 */
  let draggingAgent = $state<string | null>(null);
  let dragOverAgent = $state<string | null>(null);

  const ORDER_KEY = 'agentcenter.promptUsage.agentOrder';
  /** 按住多久才算进入拖动；短于它仍按普通点击处理。 */
  const LONG_PRESS_MS = 450;
  /** 长按前指针移动超过这个距离就取消，避免误触发。 */
  const MOVE_TOLERANCE = 8;

  type PressState = {
    pointerId: number;
    x: number;
    y: number;
    agent: string;
    el: HTMLElement;
  };
  let pressState: PressState | null = null;
  let pressTimer: ReturnType<typeof setTimeout> | null = null;
  let suppressClick = false;

  /** 读回上次拖好的 agent 顺序。 */
  function loadAgentOrder() {
    try {
      const raw = localStorage.getItem(ORDER_KEY);
      if (!raw) return;
      const arr = JSON.parse(raw);
      if (Array.isArray(arr)) {
        agentOrder = arr.filter((x): x is string => typeof x === 'string');
      }
    } catch {
      // 存坏了就当没存过，不影响页面打开
      agentOrder = [];
    }
  }

  /** 保存拖动后的顺序。 */
  function saveAgentOrder() {
    try {
      localStorage.setItem(ORDER_KEY, JSON.stringify(agentOrder));
    } catch {
      // 存储不可用时忽略，本次会话内仍按新顺序显示
    }
  }

  /** 恢复默认顺序：按合计从高到低。 */
  function resetAgentOrder() {
    agentOrder = [];
    try {
      localStorage.removeItem(ORDER_KEY);
    } catch {
      // 同上，忽略
    }
  }

  /**
   * 页面显示的 agent 顺序。
   *
   * 默认按合计从高到低；用户拖过之后按保存的顺序排，
   * 顺序表里没提到的 agent 继续按合计排并追加在末尾。
   */
  const orderedAgents = $derived.by(() => {
    const list = [...(report?.agents ?? [])];
    list.sort((a, b) => b.totalConstantTokens - a.totalConstantTokens);
    if (agentOrder.length === 0) return list;
    const rank = new Map(agentOrder.map((id, i) => [id, i]));
    return list.sort((a, b) => {
      const ra = rank.get(a.agent) ?? Number.MAX_SAFE_INTEGER;
      const rb = rank.get(b.agent) ?? Number.MAX_SAFE_INTEGER;
      return ra - rb;
    });
  });

  /** 合并所有 agent 的合计最大值，用来算条形比例。 */
  const maxTotal = $derived(
    orderedAgents.reduce((m, a) => Math.max(m, a.totalConstantTokens), 0),
  );

  /** 根据屏幕坐标找指针当前所在的 agent 卡片 id。 */
  function agentAtPoint(x: number, y: number): string | null {
    for (const el of document.querySelectorAll<HTMLElement>('[data-agent-card]')) {
      const rect = el.getBoundingClientRect();
      if (x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom) {
        return el.dataset.agentCard ?? null;
      }
    }
    return null;
  }

  /** 取消尚未开始拖动的长按计时。 */
  function cancelPress() {
    if (pressTimer !== null) {
      clearTimeout(pressTimer);
      pressTimer = null;
    }
    pressState = null;
  }

  /** 在卡片标题上按下：按住超过 LONG_PRESS_MS 才进入拖动，避免和点击展开冲突。 */
  function beginPress(e: PointerEvent, agent: string) {
    if (e.button !== 0) return;
    cancelPress();
    suppressClick = false;
    pressState = {
      pointerId: e.pointerId,
      x: e.clientX,
      y: e.clientY,
      agent,
      el: e.currentTarget as HTMLElement,
    };
    pressTimer = setTimeout(() => {
      pressTimer = null;
      if (!pressState) return;
      try {
        pressState.el.setPointerCapture(pressState.pointerId);
      } catch {
        // 某些环境不支持指针捕获时仍靠全局 pointermove/pointerup 兜底
      }
      draggingAgent = pressState.agent;
      dragOverAgent = pressState.agent;
    }, LONG_PRESS_MS);
  }

  /** 全局 pointermove：长按前移动超过阈值视为普通点击/滚动，长按后更新目标高亮。 */
  function onPointerMove(e: PointerEvent) {
    if (draggingAgent) {
      const over = agentAtPoint(e.clientX, e.clientY);
      if (over) dragOverAgent = over;
      return;
    }
    if (!pressState || e.pointerId !== pressState.pointerId) return;
    const dx = e.clientX - pressState.x;
    const dy = e.clientY - pressState.y;
    if (Math.hypot(dx, dy) > MOVE_TOLERANCE) cancelPress();
  }

  /** 全局 pointerup：结束长按或把拖动的卡片放到目标位置。 */
  function onPointerUp(e: PointerEvent) {
    if (draggingAgent) {
      const source = draggingAgent;
      const target = agentAtPoint(e.clientX, e.clientY) ?? dragOverAgent;
      draggingAgent = null;
      dragOverAgent = null;
      cancelPress();
      if (target && target !== source) moveAgent(source, target);
      // 拖动结束后浏览器仍可能给标题按钮派发一次 click，拦掉它避免误折叠
      suppressClick = true;
      setTimeout(() => (suppressClick = false), 0);
      return;
    }
    cancelPress();
  }

  /** 指针被系统取消（如窗口失焦）时清理拖动状态。 */
  function onPointerCancel() {
    draggingAgent = null;
    dragOverAgent = null;
    cancelPress();
  }

  /** 把拖动的 agent 插到目标卡片的位置并保存顺序。 */
  function moveAgent(from: string, target: string) {
    const order = orderedAgents.map((a) => a.agent);
    const fi = order.indexOf(from);
    const ti = order.indexOf(target);
    if (fi < 0 || ti < 0 || fi === ti) return;
    order.splice(fi, 1);
    order.splice(ti, 0, from);
    agentOrder = order;
    saveAgentOrder();
  }

  /** 标题点击：拖动刚结束时吞掉这次 click；否则正常展开/收起。 */
  function onHeaderClick(e: MouseEvent, agent: string) {
    if (suppressClick) {
      suppressClick = false;
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    toggleAgent(agent);
  }

  /**
   * 已探测后某条 MCP 的真实显示 token。
   *
   * 探测成功后用工具定义估算代替配置文字估算；
   * 其余状态仍显示配置估算。
   */
  function mcpDisplayTokens(m: PromptMcpUsage): number {
    return m.probeStatus === 'ok' ? m.probedTokens : m.configTokens;
  }

  /** 某个 agent 合并探测后显示的 MCP 合计（启用的、探测过的换真值）。 */
  function mcpDisplayTotal(a: PromptAgentUsage): number {
    return a.mcp
      .filter((m) => m.enabled)
      .reduce((n, m) => n + mcpDisplayTokens(m), 0);
  }

  /** 某个 agent 显示的合计（文档 + skill 常驻 + MCP 显示值）。 */
  function displayTotal(a: PromptAgentUsage): number {
    return a.docTokens + a.skillsConstantTokens + mcpDisplayTotal(a);
  }

  /**
   * 百分比条的宽度（0–100）。最大值恒为 100%，空数据不除零。
   */
  function barPct(tokens: number): number {
    if (maxTotal <= 0) return 0;
    return Math.max(0, Math.min(100, (tokens / maxTotal) * 100));
  }

  /** token 数压缩成易读写法，title 给精确值。大数字（万级）才用万。 */
  function fmt(n: number): string {
    if (n >= 100_000_000) return `${(n / 100_000_000).toFixed(2)} 亿`;
    if (n >= 10_000) return `${(n / 10_000).toFixed(1)} 万`;
    return n.toLocaleString('zh-CN');
  }

  /** 精确数字加千分位，用于 title。 */
  function exact(n: number): string {
    return n.toLocaleString('zh-CN');
  }

  /** 字节数压缩成易读写法。 */
  function fmtBytes(n: number): string {
    if (n >= 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
    if (n >= 1024) return `${(n / 1024).toFixed(1)} KB`;
    return `${n} B`;
  }

  async function load() {
    loading = true;
    error = '';
    try {
      const r = await promptUsageReport();
      report = r;
      // 默认展开合计最高的那一家，其余收起：第一眼就看到最臃肿的
      const top = [...r.agents].sort(
        (a, b) => b.totalConstantTokens - a.totalConstantTokens,
      )[0];
      openAgents = new Set(top ? [top.agent] : []);
    } catch (e) {
      error = `读取失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      loading = false;
    }
  }

  /** 切换某行展开（skill 全文 / MCP 工具明细）。 */
  function toggleRow(key: string) {
    const next = new Set(openRows);
    if (next.has(key)) next.delete(key);
    else next.add(key);
    openRows = next;
  }

  /** 切换某个 agent 卡片展开。 */
  function toggleAgent(id: string) {
    const next = new Set(openAgents);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    openAgents = next;
  }

  /**
   * 把 ISO 时间压成短日期，如 `2026-12-14 03:20`。
   *
   * 后端存的是 UTC，用本地时区显示，方便和文件时间对上。
   */
  function fmtProbedAt(iso: string): string {
    if (!iso) return '';
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso.slice(0, 16).replace('T', ' ');
    const pad = (n: number) => String(n).padStart(2, '0');
    return `${d.getFullYear()}-${pad(d.getMonth() + 1)}-${pad(d.getDate())} ${pad(
      d.getHours(),
    )}:${pad(d.getMinutes())}`;
  }

  /**
   * 探测一条 MCP server 的工具定义。
   *
   * stdio 会启动进程、http 会请求远端，可能等几十秒（后端 60 秒超时），期间禁用按钮防连点。
   * 成功：该行换成真实 token 并展开工具明细；
   * 失败/不支持：原地显示原因，不换数字（避免把没测出来的当真值）。
   * 后端会先查缓存：返回 `source = "cache"` 时说明没启动进程、
   * 用的是上次落盘的结果，行内提示会写明探测日期。
   * 已在显示缓存数字时如果这次探测失败，原样保留缓存数字和状态，
   * 只更新提示 —— 不把已经存好的结果冲掉。
   */
  async function probe(a: PromptAgentUsage, m: PromptMcpUsage) {
    if (probingId) return;
    probingId = m.id;
    const key = `${a.agent}:${m.id}`;
    const hadCache = m.probeStatus === 'ok' && m.probedTokens > 0;
    try {
      const r = await promptMcpProbe(m.id);
      if (r.status === 'ok') {
        m.probeStatus = 'ok';
        m.probeSource = r.source;
        m.probedAt = r.probedAt;
        m.probedTokens = r.probedTokens;
        m.toolCount = r.toolCount;
        m.tools = r.tools;
        m.probeError = '';
        a.hasProbedMcp = true;
        const when = r.probedAt ? `（探测于 ${fmtProbedAt(r.probedAt)}）` : '';
        const how = r.source === 'cache' ? '缓存命中，未启动进程' : '探测成功';
        probeNotice[key] = `${how}：${r.toolCount} 个工具，合计 ${fmt(r.probedTokens)} token（工具定义估算）${when}`;
        if (!openRows.has(`${a.agent}:mcp:${m.id}`)) {
          toggleRow(`${a.agent}:mcp:${m.id}`);
        }
      } else if (hadCache) {
        // 有缓存数字时失败：保留原状态和数字，只把失败原因挂到行内提示上
        probeNotice[key] = `这次探测失败，保留上次缓存的数字（探测于 ${fmtProbedAt(m.probedAt)}）：${r.error}`;
      } else {
        m.probeStatus = r.status;
        m.probeError = r.error;
        if (r.status === 'unsupported') {
          probeNotice[key] = `无法探测：${r.error}`;
        } else {
          probeNotice[key] = `探测失败：${r.error}`;
        }
      }
    } catch (e) {
      probeNotice[key] = `探测请求失败：${e instanceof Error ? e.message : String(e)}`;
    } finally {
      probingId = null;
    }
  }

  onMount(() => {
    loadAgentOrder();
    void load();
    window.addEventListener('pointermove', onPointerMove);
    window.addEventListener('pointerup', onPointerUp);
    window.addEventListener('pointercancel', onPointerCancel);
    return () => {
      window.removeEventListener('pointermove', onPointerMove);
      window.removeEventListener('pointerup', onPointerUp);
      window.removeEventListener('pointercancel', onPointerCancel);
      cancelPress();
    };
  });
</script>

<PageHead title="系统提示词占用分析">
  每家 agent 冷启动注入多少 token。
  <Tip label="口径" class="mt-1">
    文档算全文；Skill 只算常驻 name+description，全文触发时才读；
    MCP 默认只算配置，点探测才读工具定义（最慢约 60 秒，结果会缓存）。
    {#if report}
      <span class="block mt-1">{report.method}</span>
    {/if}
  </Tip>
</PageHead>

<div class="mb-4 flex flex-wrap items-center gap-2">
  <span class="text-[11px] text-[var(--color-text-faint)]">
    {agentOrder.length > 0 ? '按你拖好的顺序排' : '按合计从高到低排'}，长按卡片标题可拖动调整顺序；未安装的是预估。
  </span>
  <span class="flex-1"></span>
  {#if agentOrder.length > 0}
    <button
      type="button"
      class="text-[11px] text-[var(--color-text-faint)] underline-offset-2 hover:text-[var(--color-accent)] hover:underline"
      title="恢复按合计从高到低"
      onclick={resetAgentOrder}
    >
      恢复默认顺序
    </button>
  {/if}
  <Button onclick={() => load()} disabled={loading || probingId !== null}>
    <RefreshCw size={14} class={loading ? 'animate-spin' : ''} />
    {loading ? '读取中…' : '重新分析'}
  </Button>
</div>

{#if error}
  <div
    class="mb-4 rounded-[var(--radius-md)] border border-[var(--color-danger)] bg-[var(--color-danger-bg)] px-3 py-2 text-[12px] text-[var(--color-danger)]"
  >
    {error}
  </div>
{/if}

{#if loading}
  <div class="flex flex-col gap-2">
    {#each Array(4) as _}
      <div class="h-16 animate-pulse rounded-[var(--radius-lg)] bg-[var(--color-bg-muted)]"></div>
    {/each}
  </div>
{:else if report && report.agents.length > 0}
  <!-- 通用母版总览：实心底色一条，数字靠右，不用空心大框 -->
  <div
    class="mb-4 flex flex-wrap items-center gap-x-4 gap-y-2 rounded-[var(--radius-lg)] bg-[var(--color-bg-muted)] px-4 py-3"
  >
    <div class="min-w-0">
      <div class="flex flex-wrap items-baseline gap-x-2">
        <span class="text-[13px] font-medium">通用母版</span>
        <span class="font-[var(--font-mono)] text-[11px] text-[var(--color-text-faint)]">
          ~/.agents/AGENTS.md
        </span>
      </div>
      <p class="mt-0.5 text-[12px] text-[var(--color-text-muted)]">
        所有 agent 都读这份，通常是最大头。
      </p>
    </div>
    <span class="flex-1"></span>
    <div class="shrink-0 text-right">
      <div
        class="text-[19px] font-semibold leading-none tabular-nums"
        title={exact(report.commonTokens)}
      >
        约 {fmt(report.commonTokens)}
        <span class="text-[11px] font-normal text-[var(--color-text-faint)]">token</span>
      </div>
      <div class="mt-1 text-[11px] tabular-nums text-[var(--color-text-faint)]">
        {fmtBytes(report.commonBytes)} · {exact(report.commonBytes)} 字节
      </div>
    </div>
  </div>

  <div class="flex flex-col gap-3 {draggingAgent ? 'cursor-grabbing select-none' : ''}">
    {#each orderedAgents as a (a.agent)}
      {@const open = openAgents.has(a.agent)}
      {@const total = displayTotal(a)}
      <div
        data-agent-card={a.agent}
        class="overflow-hidden rounded-[var(--radius-lg)] border transition-colors {draggingAgent === a.agent
          ? 'border-[var(--color-accent)] opacity-60'
          : dragOverAgent === a.agent && draggingAgent
            ? 'border-[var(--color-accent)] bg-[var(--color-bg-subtle)]'
            : 'border-[var(--color-border)]'}"
      >
        <!-- 卡片头：agent 名 + 合计条 + 三部分小计 -->
        <button
          type="button"
          data-agent-drag-handle
          onpointerdown={(e) => beginPress(e, a.agent)}
          onclick={(e) => onHeaderClick(e, a.agent)}
          aria-expanded={open}
          title="点击展开/收起，长按拖动调整顺序"
          class="flex w-full flex-col gap-2 px-4 py-3 text-left hover:bg-[var(--color-bg-hover)] {draggingAgent === a.agent
            ? 'cursor-grabbing'
            : 'cursor-grab'}"
        >
          <span class="flex w-full flex-wrap items-center gap-2">
            <ChevronDown
              size={15}
              class="shrink-0 text-[var(--color-text-muted)] transition-transform {open ? '' : '-rotate-90'}"
            />
            <span class="text-[14px] font-semibold">{a.label}</span>
            {#if !a.installed}
              <Badge tone="warn">未安装（预估）</Badge>
            {/if}
            {#if a.hasProbedMcp}
              <Badge tone="info">含已探测 MCP</Badge>
            {/if}
            <span class="ml-auto text-[13px] font-medium tabular-nums" title={exact(total)}>
              约 {fmt(total)} token
            </span>
          </span>

          <!-- 合计条：文档 / skill / MCP 三段拼成一条，拉满卡头宽度（长度仍按
               所有 agent 的最大值比例，不同 agent 的条长短可直接对比）；
               右侧图例说明三段颜色，不必悬停才知道 -->
          <span class="flex w-full items-center gap-3">
            <span class="relative h-2 flex-1 overflow-hidden rounded-full bg-[var(--color-bg-muted)]">
              {#if maxTotal > 0}
                <span
                  class="absolute inset-y-0 left-0 bg-[var(--color-text)] opacity-70"
                  style="width: {barPct(a.docTokens)}%"
                  title={`指令文档 ${exact(a.docTokens)}`}
                ></span>
                <span
                  class="absolute inset-y-0 bg-[var(--color-info)] opacity-80"
                  style="left: {barPct(a.docTokens)}%; width: {barPct(a.skillsConstantTokens)}%"
                  title={`Skill 常驻 ${exact(a.skillsConstantTokens)}`}
                ></span>
                <span
                  class="absolute inset-y-0 bg-[var(--color-warn)] opacity-80"
                  style="left: {barPct(a.docTokens + a.skillsConstantTokens)}%; width: {barPct(
                    mcpDisplayTotal(a),
                  )}%"
                  title={`MCP 配置 ${exact(mcpDisplayTotal(a))}`}
                ></span>
              {/if}
            </span>
            <span
              class="hidden shrink-0 items-center gap-3 text-[10px] text-[var(--color-text-faint)] sm:flex"
            >
              <span class="flex items-center gap-1">
                <span class="h-2 w-2 rounded-full bg-[var(--color-text)] opacity-70"></span>文档
              </span>
              <span class="flex items-center gap-1">
                <span class="h-2 w-2 rounded-full bg-[var(--color-info)] opacity-80"></span>Skill
              </span>
              <span class="flex items-center gap-1">
                <span class="h-2 w-2 rounded-full bg-[var(--color-warn)] opacity-80"></span>MCP
              </span>
            </span>
          </span>

          <span class="flex w-full flex-wrap items-center gap-x-4 gap-y-1 text-[11px] text-[var(--color-text-muted)]">
            <span title={exact(a.docTokens)}>
              指令文档 <span class="tabular-nums font-medium text-[var(--color-text)]">{fmt(a.docTokens)}</span>
              {#if a.hasSpecific}
                <span class="text-[var(--color-text-faint)]">
                  （通用 {fmt(a.commonTokens)} + 专用 {fmt(a.specificTokens)}）
                </span>
              {/if}
            </span>
            <span title={exact(a.skillsConstantTokens)}>
              Skill 常驻 <span class="tabular-nums font-medium text-[var(--color-text)]">{fmt(a.skillsConstantTokens)}</span>
              <span class="text-[var(--color-text-faint)]">· {a.skills.length} 个</span>
            </span>
            <span title={exact(mcpDisplayTotal(a))}>
              MCP <span class="tabular-nums font-medium text-[var(--color-text)]">{fmt(mcpDisplayTotal(a))}</span>
              <span class="text-[var(--color-text-faint)]">
                · {a.mcp.filter((m) => m.enabled).length}/{a.mcp.length} 启用（配置估算{ a.hasProbedMcp ? '，探测过的换工具定义' : ''}）
              </span>
            </span>
            {#if a.docPath}
              <span class="font-[var(--font-mono)] text-[10px] break-all text-[var(--color-text-faint)]">
                {a.docPath}
              </span>
            {/if}
          </span>
        </button>

        {#if open}
          <div class="border-t border-[var(--color-border)] px-4 py-3">
            {#if a.note}
              <p class="mb-3 text-[11px] leading-relaxed text-[var(--color-text-muted)]">{a.note}</p>
            {/if}

            <!-- 指令文档：一张整行宽的汇总条（只有一张，不要套网格只占一格） -->
            <div class="mb-4">
              <div class="overflow-hidden rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-bg)]">
                <button
                  type="button"
                  onclick={() => toggleRow(`${a.agent}:doc`)}
                  aria-expanded={openRows.has(`${a.agent}:doc`)}
                  class="flex w-full flex-col gap-1.5 px-3 py-2.5 text-left hover:bg-[var(--color-bg-hover)]"
                >
                  <span class="flex w-full min-w-0 items-start gap-1.5">
                    <ChevronDown
                      size={14}
                      class="mt-0.5 shrink-0 text-[var(--color-text-muted)] transition-transform {openRows.has(`${a.agent}:doc`) ? '' : '-rotate-90'}"
                    />
                    <span class="min-w-0 flex-1">
                      <span class="block truncate text-[13px] font-medium leading-snug">指令文档</span>
                    </span>
                    {#if a.hasSpecific}
                      <Badge tone="info">通用+专用</Badge>
                    {:else if a.docTokens === 0}
                      <Badge tone="plain">无</Badge>
                    {/if}
                  </span>

                  <span class="flex w-full items-baseline gap-1.5">
                    <span
                      class="text-[19px] font-semibold leading-none tabular-nums"
                      title={`${exact(a.docTokens)} token（估算）`}
                    >
                      {fmt(a.docTokens)}
                    </span>
                    <span class="text-[11px] text-[var(--color-text-faint)]">token</span>
                  </span>

                  <span class="text-[11px] text-[var(--color-text-muted)]">
                    {#if a.hasSpecific}
                      通用 {fmt(a.commonTokens)} + 专用 {fmt(a.specificTokens)}
                    {:else if a.docTokens > 0}
                      直接读通用母版 · {fmtBytes(a.docBytes)}
                    {:else}
                      没有单一全局指令文件
                    {/if}
                  </span>
                </button>

                {#if openRows.has(`${a.agent}:doc`)}
                  <div class="border-t border-[var(--color-border)] px-3 py-2">
                    {#if a.docPath}
                      <div class="mb-2 font-[var(--font-mono)] text-[10px] break-all leading-relaxed text-[var(--color-text-faint)]">
                        {a.docPath}
                      </div>
                    {/if}
                    <div class="grid gap-2 text-[11px] sm:grid-cols-2">
                      <div class="rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)] px-2.5 py-2">
                        <div class="tracking-wide text-[var(--color-text-faint)]">总计</div>
                        <div class="mt-0.5 text-[13px] font-medium tabular-nums" title={exact(a.docTokens)}>
                          {fmt(a.docTokens)} token
                        </div>
                        <div class="tabular-nums text-[var(--color-text-muted)]" title={exact(a.docBytes)}>
                          {fmtBytes(a.docBytes)} · {exact(a.docBytes)} 字节
                        </div>
                      </div>
                      <div class="rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)] px-2.5 py-2">
                        <div class="tracking-wide text-[var(--color-text-faint)]">构成</div>
                        <div class="mt-0.5 text-[13px] font-medium tabular-nums">
                          通用 {fmt(a.commonTokens)}
                        </div>
                        <div class="tabular-nums text-[var(--color-text-muted)]">
                          {#if a.hasSpecific}
                            专用 {fmt(a.specificTokens)}
                          {:else}
                            无专用片段
                          {/if}
                        </div>
                      </div>
                    </div>
                    {#if a.docTokens === 0}
                      <p class="mt-2 text-[11px] text-[var(--color-text-faint)]">
                        多文件或工作区级指令不在这里统计。
                      </p>
                    {:else}
                      <p class="mt-2 text-[11px] text-[var(--color-text-muted)]">
                        在「AGENTS文档映射」页编辑。
                      </p>
                    {/if}
                  </div>
                {/if}
              </div>
            </div>

            <!-- Skill -->
            <div class="mb-4">
              <div class="mb-1.5 flex flex-wrap items-baseline gap-2">
                <span class="text-[12px] font-semibold">Skill（{a.skills.length} 个启用）</span>
                <span class="text-[11px] tabular-nums text-[var(--color-text-muted)]" title={exact(a.skillsConstantTokens)}>
                  常驻合计约 {fmt(a.skillsConstantTokens)} token
                </span>
                <span class="text-[11px] text-[var(--color-text-faint)]">
                  全文不计入合计
                </span>
              </div>
              {#if a.skills.length === 0}
                <p class="text-[11px] text-[var(--color-text-faint)]">没有启用的 skill。</p>
              {:else}
                <!-- 一个 skill 一张小卡片：卡面只放名字、状态和常驻数字，点开看全文 -->
                <div class="grid grid-cols-[repeat(auto-fit,minmax(240px,1fr))] items-start gap-2">
                  {#each a.skills as s (s.name)}
                    {@const skey = `${a.agent}:skill:${s.name}`}
                    {@const cardOpen = openRows.has(skey)}
                    <div
                      class="overflow-hidden rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-bg)]"
                    >
                      <button
                        type="button"
                        onclick={() => toggleRow(skey)}
                        aria-expanded={cardOpen}
                        class="flex w-full flex-col gap-1.5 px-3 py-2.5 text-left hover:bg-[var(--color-bg-hover)]"
                      >
                        <span class="flex w-full min-w-0 items-start gap-1.5">
                          <ChevronDown
                            size={14}
                            class="mt-0.5 shrink-0 text-[var(--color-text-muted)] transition-transform {cardOpen ? '' : '-rotate-90'}"
                          />
                          <span class="min-w-0 flex-1">
                            <span class="block truncate font-[var(--font-mono)] text-[13px] font-medium leading-snug" title={s.name}>
                              {s.name}
                            </span>
                          </span>
                          {#if s.missingDescription}
                            <Badge tone="warn">缺 description</Badge>
                          {/if}
                        </span>

                        <span class="flex w-full items-baseline gap-1.5">
                          <span
                            class="text-[19px] font-semibold leading-none tabular-nums"
                            title={`${exact(s.constantTokens)} token（常驻估算）`}
                          >
                            {fmt(s.constantTokens)}
                          </span>
                          <span class="text-[11px] text-[var(--color-text-faint)]">token 常驻</span>
                        </span>

                        <span class="text-[11px] text-[var(--color-text-muted)]">
                          全文 {fmt(s.fullTokens)}
                        </span>
                      </button>

                      {#if cardOpen}
                        <div class="border-t border-[var(--color-border)] px-3 py-2">
                          <div class="mb-2 font-[var(--font-mono)] text-[10px] break-all leading-relaxed text-[var(--color-text-faint)]">
                            {s.path}
                          </div>

                          {#if s.missingDescription}
                            <p class="mb-2 text-[11px] text-[var(--color-warn)]">
                              缺 description，在 SKILL.md 里补一句。
                            </p>
                          {:else}
                            <p class="mb-2 text-[11px] leading-relaxed text-[var(--color-text-muted)] line-clamp-3" title={s.description}>
                              {s.description}
                            </p>
                          {/if}

                          <div class="grid grid-cols-2 gap-2 text-[11px]">
                            <div class="rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)] px-2.5 py-2">
                              <div class="tracking-wide text-[var(--color-text-faint)]">常驻（计入合计）</div>
                              <div class="mt-0.5 text-[13px] font-medium tabular-nums" title={exact(s.constantTokens)}>
                                {fmt(s.constantTokens)} token
                              </div>
                              <div class="text-[var(--color-text-muted)]">
                                name + description
                              </div>
                            </div>
                            <div class="rounded-[var(--radius-sm)] bg-[var(--color-bg-muted)] px-2.5 py-2">
                              <div class="tracking-wide text-[var(--color-text-faint)]">全文（触发时才读）</div>
                              <div class="mt-0.5 text-[13px] font-medium tabular-nums" title={`${exact(s.fullTokens)} token · ${exact(s.bytes)} 字节`}>
                                {fmt(s.fullTokens)} token
                              </div>
                              <div class="text-[var(--color-text-muted)]">
                                {fmtBytes(s.bytes)} · SKILL.md 全文
                              </div>
                            </div>
                          </div>

                          <p class="mt-2 text-[11px] text-[var(--color-text-muted)]">
                            全文触发时才读，不计入合计。
                          </p>
                        </div>
                      {/if}
                    </div>
                  {/each}
                </div>
              {/if}
            </div>

            <!-- MCP -->
            <div>
              <div class="mb-1.5 flex flex-wrap items-baseline gap-2">
                <span class="text-[12px] font-semibold">MCP（{a.mcp.filter((m) => m.enabled).length} 个启用 / {a.mcp.length} 个条目）</span>
                <span class="text-[11px] tabular-nums text-[var(--color-text-muted)]" title={exact(mcpDisplayTotal(a))}>
                  合计约 {fmt(mcpDisplayTotal(a))} token
                </span>
                <span class="text-[11px] text-[var(--color-text-faint)]">
                  探测结果会缓存
                </span>
              </div>
              {#if a.mcp.length === 0}
                <p class="text-[11px] text-[var(--color-text-faint)]">没有启用的 MCP server。</p>
              {:else}
                <!-- 一条 MCP 一张小卡片：卡面只放名字、状态和占用数字，点开看详情 -->
                <div class="grid grid-cols-[repeat(auto-fit,minmax(240px,1fr))] items-start gap-2">
                  {#each a.mcp as m (m.id)}
                    {@const mkey = `${a.agent}:mcp:${m.id}`}
                    {@const cardOpen = openRows.has(mkey)}
                    <div
                      class="overflow-hidden rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-bg)]"
                    >
                      <button
                        type="button"
                        onclick={() => toggleRow(mkey)}
                        aria-expanded={cardOpen}
                        class="flex w-full flex-col gap-1.5 px-3 py-2.5 text-left hover:bg-[var(--color-bg-hover)]"
                      >
                        <span class="flex w-full min-w-0 items-start gap-1.5">
                          <ChevronDown
                            size={14}
                            class="mt-0.5 shrink-0 text-[var(--color-text-muted)] transition-transform {cardOpen ? '' : '-rotate-90'}"
                          />
                          <span class="min-w-0 flex-1">
                            <span class="block truncate text-[13px] font-medium leading-snug" title={m.name}>
                              {m.name}
                            </span>
                          </span>
                          {#if !m.enabled}
                            <Badge tone="plain">停用</Badge>
                          {:else if m.probeStatus === 'ok'}
                            {#if m.probeSource === 'cache'}
                              <Badge tone="info">缓存</Badge>
                            {:else}
                              <Badge tone="ok">已探测</Badge>
                            {/if}
                          {:else if m.probeStatus === 'unsupported'}
                            <Badge tone="warn">不可探测</Badge>
                          {:else if m.probeStatus === 'failed'}
                            <Badge tone="danger">失败</Badge>
                          {/if}
                        </span>

                        <span class="flex w-full items-baseline gap-1.5">
                          <span
                            class="text-[19px] font-semibold leading-none tabular-nums"
                            title={`${exact(mcpDisplayTokens(m))} token（估算）`}
                          >
                            {fmt(mcpDisplayTokens(m))}
                          </span>
                          <span class="text-[11px] text-[var(--color-text-faint)]">
                            token{#if m.probeStatus !== 'ok'} · 配置{/if}
                          </span>
                          <span
                            class="ml-auto truncate font-[var(--font-mono)] text-[10px] text-[var(--color-text-faint)]"
                            title={m.id}
                          >
                            {m.id}
                          </span>
                        </span>

                        {#if m.probeStatus === 'ok'}
                          <span class="text-[11px] text-[var(--color-text-muted)]">
                            {m.toolCount} 个工具{m.probedAt ? ` · ${fmtProbedAt(m.probedAt)}` : ''}
                          </span>
                        {:else if m.probeStatus === 'unsupported'}
                          <span class="text-[11px] text-[var(--color-text-muted)]">该传输方式暂不支持探测</span>
                        {:else if m.probeStatus === 'failed'}
                          <span class="text-[11px] text-[var(--color-danger)]">探测失败</span>
                        {:else}
                          <span class="text-[11px] text-[var(--color-text-muted)]">未探测</span>
                        {/if}
                      </button>

                      {#if cardOpen}
                        <div class="border-t border-[var(--color-border)] px-3 py-2">
                          <div class="mb-2 font-[var(--font-mono)] text-[10px] break-all leading-relaxed text-[var(--color-text-faint)]">
                            {m.location} · {m.transport}
                          </div>

                          {#if probeNotice[mkey]}
                            <p class="mb-2 text-[11px] leading-relaxed text-[var(--color-text-muted)]">
                              {probeNotice[mkey]}
                            </p>
                          {/if}

                          {#if m.probeStatus === 'failed' && m.probeError}
                            <p class="mb-2 font-[var(--font-mono)] text-[10px] break-all leading-relaxed text-[var(--color-danger)]">
                              {m.probeError}
                            </p>
                          {/if}

                          {#if m.probeStatus === 'ok' && m.tools.length > 0}
                            <table class="w-full border-collapse text-[11px]">
                              <thead>
                                <tr class="text-left text-[10px] text-[var(--color-text-faint)]">
                                  <th class="py-1 font-medium">工具</th>
                                  <th class="py-1 text-right font-medium">name+description</th>
                                  <th class="py-1 text-right font-medium">参数 schema</th>
                                  <th class="py-1 text-right font-medium">合计</th>
                                </tr>
                              </thead>
                              <tbody>
                                {#each m.tools as t (t.name)}
                                  <tr class="border-t border-[var(--color-border)]">
                                    <td class="py-1 font-[var(--font-mono)] text-[11px]">{t.name}</td>
                                    <td class="py-1 text-right tabular-nums">{exact(t.descriptionTokens)}</td>
                                    <td class="py-1 text-right tabular-nums">{exact(t.schemaTokens)}</td>
                                    <td class="py-1 text-right tabular-nums font-medium">{exact(t.totalTokens)}</td>
                                  </tr>
                                {/each}
                              </tbody>
                            </table>
                            <p class="mt-2 text-[11px] text-[var(--color-text-muted)]">
                              配置另计 {fmt(m.configTokens)}
                            </p>
                          {:else if m.probeStatus !== 'ok'}
                            <p class="mb-2 text-[11px] text-[var(--color-text-muted)]">
                              数字只有配置，不含工具定义。
                            </p>
                          {/if}

                          <div class="mt-2.5 flex justify-end">
                            <Button
                              size="sm"
                              variant="outline"
                              disabled={probingId !== null || !m.enabled}
                              title={m.enabled ? '启动 stdio 进程或请求远程 http 读工具列表，可能等几十秒' : '先启用这个 server'}
                              onclick={() => probe(a, m)}
                            >
                              <Radar size={13} class={probingId === m.id ? 'animate-pulse' : ''} />
                              {probingId === m.id ? '探测中…' : m.probeStatus === 'ok' ? '重新探测' : '探测工具定义'}
                            </Button>
                          </div>
                        </div>
                      {/if}
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          </div>
        {/if}
      </div>
    {/each}
  </div>

  <Tip label="怎么读" class="mt-4">
    文档通常是大头。MCP 要点探测才知道真实占用，经常比配置那行大几十倍。
  </Tip>
{:else if !loading}
  <div
    class="rounded-[var(--radius-lg)] border border-dashed border-[var(--color-border-strong)] px-6 py-12 text-center text-[13px] text-[var(--color-text-faint)]"
  >
    没有读到任何 agent 的数据。
  </div>
{/if}
