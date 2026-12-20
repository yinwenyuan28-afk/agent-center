<script lang="ts">
  /**
   * 应用外壳：左侧导航 + 右侧页面。
   *
   * 视觉向 ChatGPT 靠：侧栏用略深的底色，选中项是圆角高亮块而不是左侧竖条。
   * 导航不用路由库，一个 $state 记当前页面就够——四个页面、无深层链接需求。
   *
   * 侧栏可以收成一条只剩图标的窄栏：每个条目在展开和收起时用的是同一个图标，
   * 收起后靠悬停提示看名字。收没收起记在 localStorage 里，下次打开保持原样。
   */
  import Mappings from './pages/Mappings.svelte';
  import Skills from './pages/Skills.svelte';
  import Store from './pages/Store.svelte';
  import Providers from './pages/Providers.svelte';
  import Mcp from './pages/Mcp.svelte';
  import PromptUsage from './pages/PromptUsage.svelte';
  import Usage from './pages/Usage.svelte';
  import Git from './pages/Git.svelte';
  import Settings from './pages/Settings.svelte';
  import TitleBar from './lib/components/TitleBar.svelte';
  import Splash from './lib/components/Splash.svelte';
  import type { LucideIcon } from '@lucide/svelte';
  import {
    ChartColumn,
    ChevronRight,
    Download,
    FileText,
    Gauge,
    GitBranch,
    Network,
    PanelLeftClose,
    PanelLeftOpen,
    Plug,
    Puzzle,
    Settings as SettingsIcon,
  } from '@lucide/svelte';
  import { isNative } from './lib/ipc';
  import { cn } from './lib/utils';

  type Page =
    | 'mappings'
    | 'skills'
    | 'store'
    | 'providers'
    | 'providers-enable'
    | 'mcp'
    | 'prompt-usage'
    | 'usage'
    | 'settings'
    | 'git';

  /** 侧栏条目的公共部分。图标在展开和收起两种状态下都要显示，所以放在这一层。 */
  type NavItem = {
    id: Page;
    label: string;
    icon: LucideIcon;
  };

  type PageDef = NavItem & {
    /** 右侧的小字备注，只在这项是叶子时显示 */
    hint: string;
    /** 有它就是可展开的二级菜单 */
    children?: NavItem[];
  };

  /**
   * 侧栏条目。带 `children` 的是可展开的二级菜单。
   *
   * Provider 拆成两页而不是页内切换：两件事的分工本来就不一样
   * （管池子 vs 管分配），放进侧栏比藏在页面里更容易发现。
   */
  const pages: PageDef[] = [
    { id: 'mappings', label: 'AGENTS文档映射', hint: 'AGENTS.md', icon: FileText },
    { id: 'skills', label: 'Skills', hint: '中心库', icon: Puzzle },
    { id: 'store', label: 'Skills 安装与更新', hint: '第三方', icon: Download },
    // Provider 一项两页：管池子、管分配
    {
      id: 'providers',
      label: 'Provider',
      hint: '',
      icon: Plug,
      children: [
        { id: 'providers', label: 'provider 管理', icon: Plug },
        { id: 'providers-enable', label: '启用 provider', icon: Plug },
      ],
    },
    { id: 'mcp', label: 'MCP', hint: '池 + 分配', icon: Network },
    // 系统提示词占用：冷启动时注入了多少，各 agent 横向对比
    { id: 'prompt-usage', label: '系统提示词占用分析', hint: '冷启动', icon: Gauge },
    // 用量统计：读各 agent 自己写的会话文件，默认不读
    { id: 'usage', label: 'Token 用量', hint: '按需读取', icon: ChartColumn },
    { id: 'git', label: 'Git', hint: '版本管理', icon: GitBranch },
    { id: 'settings', label: '设置', hint: '', icon: SettingsIcon },
  ];

  let current = $state<Page>('mappings');

  /**
   * 开机动画是否显示。主界面先照常挂载（数据在其下加载），
   * Splash 播完睁眼并上下分开退场后由它自己回调 onDone 摘掉。
   */
  let showSplash = $state(true);

  /** 哪些分组是展开的。Provider 默认展开，因为它是常用入口。 */
  let expanded = $state<Set<string>>(new Set(['providers']));

  /** 侧栏收起状态在 localStorage 里的键。 */
  const SIDEBAR_KEY = 'agentcenter.sidebarCollapsed';

  /** 侧边栏是否收起。收起后只剩一条图标栏。 */
  let collapsed = $state(localStorage.getItem(SIDEBAR_KEY) === '1');

  /** 某个分组下有没有子项被选中（决定父项是否高亮）。 */
  function groupActive(children: NavItem[] | undefined): boolean {
    return !!children?.some((c) => c.id === current);
  }

  function toggleGroup(id: string) {
    const next = new Set(expanded);
    if (next.has(id)) {
      next.delete(id);
    } else {
      next.add(id);
      // 展开时如果这个分组下没有任何子项被选中，直接落到第一个子项上，
      // 否则用户点了展开却看不到对应内容，还得再点一次
      const group = pages.find((p) => p.id === id);
      const kids = group?.children;
      if (kids && kids.length > 0 && !kids.some((c) => c.id === current)) {
        current = kids[0].id;
      }
    }
    expanded = next;
  }

  function setCollapsed(next: boolean) {
    collapsed = next;
    flyout = null;
    localStorage.setItem(SIDEBAR_KEY, next ? '1' : '0');
  }

  /**
   * 收起状态下打开的分组小菜单（图标栏旁边弹出的子项列表）。
   *
   * `top` 是触发按钮在视口里的上边距，弹窗按它对齐。只记分组 id 和位置，
   * 子项内容点了的时候现查 pages。
   */
  let flyout = $state<{ id: string; top: number } | null>(null);

  /**
   * 收起状态下点分组图标：在旁边弹小菜单选子项，侧边栏本身不展开。
   * 再点一次同一个图标关掉。
   */
  function openRailGroup(page: PageDef, ev: MouseEvent) {
    const r = (ev.currentTarget as HTMLElement).getBoundingClientRect();
    flyout = flyout?.id === page.id ? null : { id: page.id, top: r.top };
  }

  /** 收起状态下点具体页面（叶子）：直接切页，侧边栏保持收起。 */
  function pickRailLeaf(page: PageDef) {
    flyout = null;
    current = page.id;
  }

  /** 小菜单里点了某个子项：切页并关掉小菜单，侧边栏仍保持收起。 */
  function pickRailChild(childId: Page) {
    flyout = null;
    current = childId;
  }
</script>

<!-- 按 Esc 关掉收起时弹出的分组小菜单 -->
<svelte:window
  onkeydown={(e: KeyboardEvent) => {
    if (e.key === 'Escape') flyout = null;
  }}
/>

<div class="flex h-full flex-col">
  <!-- 自绘标题栏。浏览器预览时组件内部判断 isNative，不渲染 -->
  <TitleBar />

  <div class="flex min-h-0 flex-1">
    <!-- 侧栏。收起时宽度从 224px 缩到 52px，内容区自动占满让出来的宽度 -->
    <nav
      aria-label="主导航"
      class={cn(
        'flex shrink-0 flex-col gap-1.5 overflow-x-hidden overflow-y-auto border-r border-[var(--color-border)] bg-[var(--color-bg-subtle)] transition-[width,padding] duration-150',
        collapsed ? 'w-[52px] p-2' : 'w-[224px] p-3',
      )}
    >
      <!-- 顶行：标识靠左（浏览器预览时才有），「收起 / 展开」按钮靠右；
           收起时这一行只剩按钮，居中 -->
      <div class={cn('flex items-center pb-2', collapsed ? 'justify-center' : '')}>
        {#if !collapsed}
          <!-- 标题栏里已经有 agentcenter 了，原生模式下这里不再重复，
               只在浏览器预览时保留一个标识 -->
          <div class="min-w-0 flex-1 px-2">
            {#if !isNative}
              <div class="text-[15px] font-semibold tracking-tight text-[var(--color-text)]">
                agentcenter
              </div>
              <div
                class="mt-1 inline-flex items-center rounded-[var(--radius-sm)] bg-[var(--color-warn-bg)] px-1.5 py-0.5 text-[10px] font-medium text-[var(--color-warn)]"
                title="当前是浏览器预览，所有数据都是假的。要看真实数据请运行 exe"
              >
                假数据预览
              </div>
            {/if}
          </div>
        {/if}
        <button
          type="button"
          aria-expanded={!collapsed}
          aria-label={collapsed ? '展开侧边栏' : '收起侧边栏'}
          title={collapsed ? '展开侧边栏' : '收起侧边栏'}
          onclick={() => setCollapsed(!collapsed)}
          class="flex h-7 w-7 shrink-0 items-center justify-center rounded-[var(--radius-sm)] text-[var(--color-text-muted)] transition-colors hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]"
        >
          {#if collapsed}
            <PanelLeftOpen size={15} />
          {:else}
            <PanelLeftClose size={15} />
          {/if}
        </button>
      </div>

      {#each pages as page (page.id)}
        {@const Icon = page.icon}
        {#if collapsed}
          <!-- 收起状态：每个条目一枚图标，名字放在悬停提示里。
               点叶子直接切页（不展开侧栏）；点分组图标在旁边弹小菜单选子项。 -->
          {@const on = page.id === current || groupActive(page.children)}
          {@const menuOpen = page.children !== undefined && flyout?.id === page.id}
          <button
            type="button"
            aria-current={on ? 'page' : undefined}
            aria-haspopup={page.children ? 'menu' : undefined}
            aria-expanded={page.children ? menuOpen : undefined}
            aria-label={page.label}
            title={page.label}
            onclick={(e) => (page.children ? openRailGroup(page, e) : pickRailLeaf(page))}
            class={cn(
              'flex h-9 w-9 shrink-0 items-center justify-center rounded-[var(--radius-sm)] transition-colors',
              on || menuOpen
                ? 'bg-[var(--color-bg-muted)] text-[var(--color-text)]'
                : 'text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]',
            )}
          >
            <Icon size={16} />
          </button>
        {:else if page.children}
          {@const active = groupActive(page.children)}
          {@const open = expanded.has(page.id)}
          <!-- 有子项的分组：和叶子长同一副样子（图标槽 + 标签，右侧换成展开箭头），
               点这一行只展开/收起子项，不切页 -->
          <button
            type="button"
            aria-expanded={open}
            onclick={() => toggleGroup(page.id)}
            class={cn(
              'flex w-full items-center justify-between gap-2 rounded-[var(--radius-sm)] px-1.5 py-1.5 text-left text-[13px] transition-colors',
              active
                ? 'font-medium text-[var(--color-text)]'
                : 'text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]',
            )}
          >
            <span class="flex min-w-0 items-center gap-1.5">
              <span
                class="flex w-[15px] shrink-0 items-center justify-center {active
                  ? 'text-[var(--color-text)]'
                  : 'text-[var(--color-text-faint)]'}"
                aria-hidden="true"
              >
                <Icon size={15} />
              </span>
              <span class="truncate">{page.label}</span>
            </span>
            <span class="flex w-[15px] shrink-0 items-center justify-center" aria-hidden="true">
              <ChevronRight
                size={13}
                class="text-[var(--color-text-faint)] transition-transform {open ? 'rotate-90' : ''}"
              />
            </span>
          </button>

          {#if open}
            <!-- 子项区：和叶子行同款（图标槽 + 13px 标签），整体右移一格，
                 让子项图标对齐到分组标签的起点。选中态只落在子项上，
                 分组行靠文字加粗表示「里面有当前页」。 -->
            <div class="ml-[21px] flex flex-col gap-1.5">
              {#each page.children as child (child.id)}
                {@const on = current === child.id}
                {@const ChildIcon = child.icon}
                <button
                  type="button"
                  aria-current={on ? 'page' : undefined}
                  onclick={() => (current = child.id)}
                  class={cn(
                    'flex w-full items-center gap-1.5 rounded-[var(--radius-sm)] px-1.5 py-1.5 text-left text-[13px] transition-colors',
                    on
                      ? 'bg-[var(--color-bg-muted)] font-medium text-[var(--color-text)]'
                      : 'text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]',
                  )}
                >
                  <span
                    class="flex w-[15px] shrink-0 items-center justify-center {on
                      ? 'text-[var(--color-text)]'
                      : 'text-[var(--color-text-faint)]'}"
                    aria-hidden="true"
                  >
                    <ChildIcon size={15} />
                  </span>
                  <span class="truncate">{child.label}</span>
                </button>
              {/each}
            </div>
          {/if}
        {:else}
          <!-- 顶级叶子节点：图标和上面的分组箭头占同样宽度，
               文字起点才能对齐 -->
          <button
            type="button"
            aria-current={current === page.id ? 'page' : undefined}
            onclick={() => (current = page.id)}
            class={cn(
              'flex w-full items-center justify-between gap-2 rounded-[var(--radius-sm)] px-1.5 py-1.5 text-left text-[13px] transition-colors',
              current === page.id
                ? 'bg-[var(--color-bg-muted)] font-medium text-[var(--color-text)]'
                : 'text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]',
            )}
          >
            <span class="flex min-w-0 items-center gap-1.5">
              <span
                class="flex w-[15px] shrink-0 items-center justify-center {current === page.id
                  ? 'text-[var(--color-text)]'
                  : 'text-[var(--color-text-faint)]'}"
                aria-hidden="true"
              >
                <Icon size={15} />
              </span>
              <span class="truncate">{page.label}</span>
            </span>
            <span class="shrink-0 text-[10px] text-[var(--color-text-faint)]">{page.hint}</span>
          </button>
        {/if}
      {/each}

      {#if !collapsed}
        <div class="mt-auto px-2 pt-4 text-[10px] leading-relaxed text-[var(--color-text-faint)]">
          ~/.agents 为中心库
        </div>
      {/if}
    </nav>

    <!-- 收起时的分组小菜单：在图标栏右侧弹出子项，选完切页、侧栏不展开。
         点外面空白（透明遮罩）或按 Esc 关掉。 -->
    {#if flyout}
      {@const group = pages.find((p) => p.id === flyout?.id)}
      <button
        type="button"
        aria-label="关闭菜单"
        class="fixed inset-0 z-40 cursor-default bg-transparent"
        onclick={() => (flyout = null)}
      ></button>
      {#if group?.children}
        <div
          role="menu"
          aria-label={group.label}
          class="fixed z-50 w-[176px] rounded-[var(--radius-md)] border border-[var(--color-border)] bg-[var(--color-bg)] p-1 shadow-xl"
          style={`left: 60px; top: ${flyout.top}px`}
        >
          {#each group.children as child (child.id)}
            {@const ChildIcon = child.icon}
            {@const on = current === child.id}
            <button
              type="button"
              role="menuitem"
              aria-current={on ? 'page' : undefined}
              onclick={() => pickRailChild(child.id)}
              class={cn(
                'flex w-full items-center gap-1.5 rounded-[var(--radius-sm)] px-1.5 py-1.5 text-left text-[13px] transition-colors',
                on
                  ? 'bg-[var(--color-bg-muted)] font-medium text-[var(--color-text)]'
                  : 'text-[var(--color-text-muted)] hover:bg-[var(--color-bg-hover)] hover:text-[var(--color-text)]',
              )}
            >
              <span
                class="flex w-[15px] shrink-0 items-center justify-center {on
                  ? 'text-[var(--color-text)]'
                  : 'text-[var(--color-text-faint)]'}"
                aria-hidden="true"
              >
                <ChildIcon size={15} />
              </span>
              <span class="truncate">{child.label}</span>
              {#if on}
                <span class="ml-auto text-[11px] text-[var(--color-text-faint)]">✓</span>
              {/if}
            </button>
          {/each}
        </div>
      {/if}
    {/if}

    <!-- 内容区 -->
    <main class="min-w-0 flex-1 overflow-y-auto px-8 py-7">
      {#if current === 'mappings'}
        <Mappings />
      {:else if current === 'skills'}
        <Skills />
      {:else if current === 'store'}
        <Store />
      {:else if current === 'providers'}
        <Providers view="provider" />
      {:else if current === 'providers-enable'}
        <Providers
          view="agent"
          onGoProviderPool={() => (current = 'providers')}
        />
      {:else if current === 'mcp'}
        <Mcp />
      {:else if current === 'prompt-usage'}
        <PromptUsage />
      {:else if current === 'usage'}
        <Usage />
      {:else if current === 'settings'}
        <Settings />
      {:else}
        <Git />
      {/if}
    </main>
  </div>
</div>

<!-- 开机动画：固定定位盖住整窗，播完后自己摘掉自己 -->
{#if showSplash}
  <Splash onDone={() => (showSplash = false)} />
{/if}
