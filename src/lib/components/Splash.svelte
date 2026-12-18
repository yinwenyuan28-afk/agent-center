<script lang="ts">
  /**
   * 开机动画遮罩：全屏深色面板上，一只眼睛从闭合到睁开，
   * 随后面板沿水平中线分成上下两半退场，露出下面的主界面。
   *
   * 做法要点：
   * - 眼睛位于页面正中、正好被水平中线切成两半。舞台（眼睛、字标、发丝线）
   *   渲染两份，用 clip-path 各留一半；退场时两半分别跟随上下面板移出屏幕，
   *   看起来像眼睛印在遮罩上，被撕成两半带走。
   * - 睁眼不靠 JS 逐帧计算：SVG 里上下两块与面板同色的矩形（眼睑）向外收起，
   *   露出下面的眼白与虹膜。JS 只负责计时、切到退场阶段和卸载。
   * - 点击遮罩任意处或按任意键可以跳过；动画总时长约 3 秒，不合格时不会卡住界面，
   *   因为主界面在遮罩下正常加载。
   * - 系统开启「减少动效」时跳过睁眼过程，直接退场（见 onMount）。
   */
  import { onMount } from 'svelte';

  /** 遮罩阶段：show = 睁眼过程中，split = 上下两半分开退场中。 */
  type Phase = 'show' | 'split';

  /**
   * 眼睛睁开过程的总时长（毫秒），到时切到 split。
   * 必须与 <style> 里的动画延时对齐：眼睑 0.4s 起收、0.9s 收完，
   * 字母 1.15s 起逐个淡入，中线光带在结束前亮到最强。
   */
  const OPEN_MS = 2150;

  /** 面板退场过渡的时长（毫秒），与下面 .half / .stage-layer 的 transition 一致。 */
  const SPLIT_MS = 900;

  /**
   * 组件参数。
   * onDone: 退场结束后调用，父组件据此把遮罩从页面上摘掉。
   */
  let { onDone }: { onDone: () => void } = $props();

  let phase = $state<Phase>('show');

  /** 系统是否要求减少动效。是的话跳过睁眼过程，直接退场。 */
  let reduced = $state(false);

  /** 遮罩根元素，用来挂「点击跳过」监听；放在 onMount 里读当时已挂载的值。 */
  let rootEl = $state<HTMLDivElement>();

  let openTimer: ReturnType<typeof setTimeout> | undefined;
  let doneTimer: ReturnType<typeof setTimeout> | undefined;

  /** 单词拆成单个字母，逐个淡入用。 */
  const letters = 'agentcenter'.split('');

  /**
   * 立即进入退场阶段。点击、按键跳过时和到时自动退场都走这个函数。
   * 参数：无。返回值：无。
   * 设计意图：已经在退场就直接返回，避免连点时反复重启计时器。
   */
  function startSplit() {
    if (phase === 'split') return;
    phase = 'split';
    if (openTimer) clearTimeout(openTimer);
    doneTimer = setTimeout(onDone, reduced ? 250 : SPLIT_MS);
  }

  /**
   * 键盘跳过：任意键都算确认，立刻退场。
   * 参数：无（不区分具体按键）。返回值：无。
   */
  function onKeydown() {
    startSplit();
  }

  onMount(() => {
    reduced = window.matchMedia('(prefers-reduced-motion: reduce)').matches;
    openTimer = setTimeout(startSplit, reduced ? 150 : OPEN_MS);
    window.addEventListener('keydown', onKeydown);
    rootEl?.addEventListener('pointerdown', startSplit);
    return () => {
      if (openTimer) clearTimeout(openTimer);
      if (doneTimer) clearTimeout(doneTimer);
      window.removeEventListener('keydown', onKeydown);
      rootEl?.removeEventListener('pointerdown', startSplit);
    };
  });
</script>

<!--
  眼睛舞台：眼睛 + 字标 + 说明 + 发丝进度线。

  同一套内容要渲染两份（上半、下半各一份），参数 suffix 给 SVG 内部的
  clipPath 和渐变 id 加后缀，避免两份同名 id 冲突。
  舞台用 padding-top 把眼睛精确推到屏幕正中（见 <style> 里 .stage-inner 的说明），
  这样 clip-path 的 50% 切分正好切过眼睛和瞳孔的中心。
-->
{#snippet stage(suffix: string)}
  <div class="stage-inner">
    <div class="eye-wrap">
      <span class="ring ring-1"></span>
      <span class="ring ring-2"></span>
      <!-- viewBox 上下各裁掉空白：眼睛实际高度只占 480×240 的中间一段，裁短后眼睛离下面的字标更近。
           裁切不影响 clipPath 和各元素的 user 单位坐标，overflow: visible 也保证外圈细框不被切。 -->
      <svg class="eye-svg" viewBox="0 40 480 160" aria-hidden="true" focusable="false">
        <defs>
          <clipPath id="eyeClip-{suffix}">
            <path d="M24 120 C120 30 360 30 456 120 C360 210 120 210 24 120 Z" />
          </clipPath>
          <radialGradient id="irisGrad-{suffix}" cx="50%" cy="40%" r="70%">
            <stop offset="0%" stop-color="#45454d" />
            <stop offset="55%" stop-color="#232329" />
            <stop offset="100%" stop-color="#121215" />
          </radialGradient>
        </defs>

        <!-- 眼眶外圈：第二道细框，睁开时微微外扩 -->
        <path
          class="eye-echo"
          d="M24 120 C120 30 360 30 456 120 C360 210 120 210 24 120 Z"
        />
        <!-- 眼白与虹膜：裁进眼形，上下眼睑在同一裁切内向外收起 -->
        <g clip-path="url(#eyeClip-{suffix})">
          <rect class="eye-white" x="0" y="0" width="480" height="240" />
          <g class="iris-group">
            <circle class="iris-disc" cx="240" cy="120" r="64" fill="url(#irisGrad-{suffix})" />
            <circle class="iris-ticks" cx="240" cy="120" r="53" />
            <circle class="iris-ring" cx="240" cy="120" r="38" />
            <g class="pupil-group">
              <circle class="pupil" cx="240" cy="120" r="20" />
              <circle class="pupil-shine" cx="233" cy="113" r="4.5" />
              <circle class="pupil-shine-sm" cx="247" cy="127" r="2" />
            </g>
          </g>
          <!-- 眼睑：与面板同色，睁开时上下分别向外退，露出眼白和虹膜 -->
          <rect class="lid lid-top" x="-20" y="-32" width="520" height="154" />
          <rect class="lid lid-bottom" x="-20" y="118" width="520" height="154" />
          <!-- 闭眼时的一条弧线，睁开后淡出 -->
          <path class="slit" d="M56 120 Q240 133 424 120" />
        </g>
        <path
          class="eye-outline"
          d="M24 120 C120 30 360 30 456 120 C360 210 120 210 24 120 Z"
        />
        <!-- 上眼睑褶线：眼睛打开后才淡入 -->
        <path class="lid-crease" d="M84 104 C160 40 320 40 396 104" />
        <!-- 眼角两短杠：睁开到位后向外探出，像取景框的角标 -->
        <line class="corner-tick corner-l" x1="2" y1="120" x2="16" y2="120" />
        <line class="corner-tick corner-r" x1="464" y1="120" x2="478" y2="120" />
      </svg>
    </div>

    <div class="wordmark" aria-hidden="true">
      {#each letters as ch, i (i)}
        <span class="word-letter" style="animation-delay: {1150 + i * 45}ms">{ch}</span>
      {/each}
    </div>
    <div class="caption">多个 AI agent · 一个中心</div>
    <div class="loadline"><span class="loadline-fill"></span></div>
  </div>
{/snippet}

<div
  bind:this={rootEl}
  class="splash"
  class:split={phase === 'split'}
  class:reduced
  aria-hidden="true"
>
  <!-- 上下两半面板：退场时分别向上、向下移出屏幕 -->
  <div class="half half-top"></div>
  <div class="half half-bottom"></div>
  <!-- 水平中线：睁眼过程中逐渐亮起，退场时熄灭 -->
  <div class="seam"></div>
  <!-- 舞台分两份渲染，各 clip-path 留一半，退场时随面板一起走 -->
  <div class="stage-layer stage-top">{@render stage('top')}</div>
  <div class="stage-layer stage-bottom">{@render stage('bottom')}</div>
  <div class="skip-hint">点击任意处或按任意键跳过</div>
</div>

<style>
  /*
   * 遮罩整体：深色固定色，不跟随明暗主题。
   * 开机瞬间先看到的是这块深色面板，必须和明暗主题都搭得住，所以不用变量。
   */
  .splash {
    position: fixed;
    inset: 0;
    z-index: 100;
    overflow: hidden;
    color: #ececec;
    font-family: var(--font-sans);
    user-select: none;
    cursor: pointer;
  }

  .splash.split {
    pointer-events: none;
  }

  /*
   * 上下两半面板。每半的底色是径向渐变：光心放在靠中线那一侧的边上，
   * 两半拼起来时亮斑正好落在眼睛位置，不会在中线处出现拼接缝。
   * 高度 50.5% 是故意多出 0.5%：两半重叠一点，避免中线处露出主界面的细缝。
   */
  .half {
    position: absolute;
    left: 0;
    right: 0;
    height: 50.5%;
    background: #0e0e10;
    transition: transform 0.9s cubic-bezier(0.76, 0, 0.24, 1);
    will-change: transform;
  }

  .half-top {
    top: 0;
    background: radial-gradient(90% 135% at 50% 100%, #17181c 0%, #0e0e10 62%);
  }

  .half-bottom {
    bottom: 0;
    background: radial-gradient(90% 135% at 50% 0%, #17181c 0%, #0e0e10 62%);
  }

  .splash.split .half-top {
    transform: translateY(-100%);
  }

  .splash.split .half-bottom {
    transform: translateY(100%);
  }

  /* 水平中线：睁眼过程结束前亮到最强，退场时立刻熄灭，避免光带跟着面板飞 */
  .seam {
    position: absolute;
    left: 0;
    right: 0;
    top: 50%;
    height: 1px;
    margin-top: -0.5px;
    background: rgba(236, 236, 236, 0.9);
    box-shadow:
      0 0 12px rgba(236, 236, 236, 0.65),
      0 0 42px rgba(236, 236, 236, 0.3);
    opacity: 0.95;
    animation: seam-pulse 2.15s ease both;
    transition: opacity 0.25s ease;
  }

  .splash.split .seam {
    opacity: 0 !important;
  }

  @keyframes seam-pulse {
    0%,
    62% {
      opacity: 0.12;
    }
    82% {
      opacity: 0.55;
    }
    100% {
      opacity: 0.95;
    }
  }

  /*
   * 舞台层：全屏铺满，靠 clip-path 只留上半或下半。
   * 退场时移动的是整层（连同 clip-path 一起），不是里面的内容：
   * 这样上半层中「中线以下」的内容（字标、说明）永远在裁切区外，
   * 不会在面板退场后漏进已露出的主界面上留残影。
   * 移动距离 50.5vh 与面板高度一致，眼睛两半看起来像印在面板上一起走。
   */
  .stage-layer {
    position: absolute;
    inset: 0;
    transition: transform 0.9s cubic-bezier(0.76, 0, 0.24, 1);
    will-change: transform;
  }

  .stage-top {
    clip-path: inset(0 0 50% 0);
  }

  .stage-bottom {
    clip-path: inset(50% 0 0 0);
  }

  .splash.split .stage-top {
    transform: translateY(-50.5vh);
  }

  .splash.split .stage-bottom {
    transform: translateY(50.5vh);
  }

  /*
   * 舞台内层：眼睛下方的字标、下说明、发丝线总高度是 79px
   *（20px 字标上距 + 20px 字标 + 8px + 16px 说明 + 14px + 1px 发丝线）。
   * 给内层加 79px 的 padding-top，flex 居中后的眼睛正好落在屏幕正中，
   * 裁切线才会正正切过瞳孔中心。改下面任何一处高度，都要同步改这里。
   * （退场移动的是外层 .stage-layer，不是这里，见那边的注释。）
   */
  .stage-inner {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding-top: 79px;
  }

  .eye-wrap {
    position: relative;
    display: flex;
  }

  /*
   * 眼睛后方的两圈声波光环：眼睛睁开到位后依次扩散淡出。
   * 定位以眼睛中心为准（left/top 50% 是 .eye-wrap 的中心，也就是眼睛中心）。
   */
  .ring {
    position: absolute;
    left: 50%;
    top: 50%;
    border: 1px solid rgba(236, 236, 236, 0.35);
    border-radius: 50%;
    opacity: 0;
    pointer-events: none;
    animation: ring-pulse 0.85s ease-out both;
  }

  .ring-1 {
    width: 240px;
    height: 240px;
    margin: -120px 0 0 -120px;
    animation-delay: 1s;
  }

  .ring-2 {
    width: 284px;
    height: 284px;
    margin: -142px 0 0 -142px;
    animation-delay: 1.25s;
  }

  @keyframes ring-pulse {
    0% {
      opacity: 0;
      transform: scale(0.55);
    }
    20% {
      opacity: 0.5;
    }
    100% {
      opacity: 0;
      transform: scale(1.15);
    }
  }

  .eye-svg {
    width: min(520px, 78vw);
    height: auto;
    overflow: visible;
    animation: eye-in 0.55s cubic-bezier(0.6, 0, 0.3, 1) both;
  }

  @keyframes eye-in {
    from {
      opacity: 0;
      transform: translateY(10px) scale(0.97);
    }
    to {
      opacity: 1;
      transform: none;
    }
  }

  .eye-white {
    fill: #f0eee8;
  }

  .eye-outline {
    fill: none;
    stroke: #ececec;
    stroke-width: 2.5;
    animation: outline-in 0.5s ease both;
  }

  @keyframes outline-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }

  .eye-echo {
    fill: none;
    stroke: rgba(236, 236, 236, 0.22);
    stroke-width: 1;
    transform-box: fill-box;
    transform-origin: center;
    animation: echo-spread 1.15s cubic-bezier(0.6, 0, 0.3, 1) 0.5s both;
  }

  @keyframes echo-spread {
    from {
      opacity: 0;
      transform: scale(0.97);
    }
    to {
      opacity: 1;
      transform: scale(1.08);
    }
  }

  /*
   * 眼睑：与面板同色的两块矩形，把眼白和虹膜盖住。
   * 睁眼时分别向上、向下收起 130 个单位，彻底退出眼形裁切区。
   */
  .lid {
    fill: #0e0e10;
  }

  .lid-top {
    animation: lid-open-top 0.9s cubic-bezier(0.65, 0, 0.25, 1) 0.4s both;
  }

  .lid-bottom {
    animation: lid-open-bottom 0.9s cubic-bezier(0.65, 0, 0.25, 1) 0.4s both;
  }

  @keyframes lid-open-top {
    from {
      transform: translateY(0);
    }
    to {
      transform: translateY(-130px);
    }
  }

  @keyframes lid-open-bottom {
    from {
      transform: translateY(0);
    }
    to {
      transform: translateY(130px);
    }
  }

  /* 闭眼弧线：开始时是唯一可见的眼睛轮廓，开眼后立刻淡出 */
  .slit {
    fill: none;
    stroke: #ececec;
    stroke-width: 2;
    stroke-linecap: round;
    opacity: 0.9;
    animation: slit-out 0.45s ease 0.55s both;
  }

  @keyframes slit-out {
    from {
      opacity: 0.9;
    }
    to {
      opacity: 0;
    }
  }

  /*
   * 虹膜：先缩放放大到位，然后左右各瞥一眼再回正，像刚睁眼时在打量四周。
   * 1.75s 正好在退场开始（2.15s）时结束。
   */
  .iris-group {
    transform-box: fill-box;
    transform-origin: center;
    animation: iris-open 1.75s cubic-bezier(0.6, 0, 0.3, 1) 0.4s both;
  }

  @keyframes iris-open {
    0% {
      transform: scale(0.72) translateX(0);
    }
    30% {
      transform: scale(1.04) translateX(0);
    }
    42% {
      transform: scale(1) translateX(0);
    }
    58% {
      transform: scale(1) translateX(9px);
    }
    74% {
      transform: scale(1) translateX(-7px);
    }
    88%,
    100% {
      transform: scale(1) translateX(0);
    }
  }

  .iris-disc {
    stroke: rgba(255, 255, 255, 0.85);
    stroke-width: 1.5;
  }

  /* 虹膜刻度环：用虚线描边冒充刻度，开眼时转半圈回正，像镜头对焦 */
  .iris-ticks {
    fill: none;
    stroke: rgba(236, 236, 236, 0.75);
    stroke-width: 5;
    stroke-dasharray: 2 5.24;
    transform-box: fill-box;
    transform-origin: center;
    animation: tick-settle 1.7s cubic-bezier(0.6, 0, 0.3, 1) 0.4s both;
  }

  @keyframes tick-settle {
    from {
      transform: rotate(-26deg);
    }
    to {
      transform: rotate(0deg);
    }
  }

  .iris-ring {
    fill: none;
    stroke: rgba(255, 255, 255, 0.35);
    stroke-width: 1;
  }

  /* 瞳孔：先放大再回落，像光线进来时瞳孔张开 */
  .pupil-group {
    transform-box: fill-box;
    transform-origin: center;
    animation: pupil-dilate 0.95s ease-out 0.55s both;
  }

  @keyframes pupil-dilate {
    0% {
      transform: scale(0.55);
    }
    55% {
      transform: scale(1.18);
    }
    100% {
      transform: scale(1);
    }
  }

  .pupil {
    fill: #060607;
    stroke: rgba(255, 255, 255, 0.55);
    stroke-width: 1;
  }

  .pupil-shine {
    fill: #ffffff;
  }

  .pupil-shine-sm {
    fill: #ffffff;
    opacity: 0.65;
  }

  .lid-crease {
    fill: none;
    stroke: rgba(236, 236, 236, 0.55);
    stroke-width: 1.5;
    stroke-linecap: round;
    transform-box: fill-box;
    transform-origin: center;
    animation: crease-in 0.7s ease 1s both;
  }

  @keyframes crease-in {
    from {
      opacity: 0;
      transform: translateY(14px);
    }
    to {
      opacity: 1;
      transform: translateY(0);
    }
  }

  .corner-tick {
    stroke: rgba(236, 236, 236, 0.6);
    stroke-width: 2;
    stroke-linecap: round;
    transform-box: fill-box;
    animation: tick-out 0.45s ease 1.05s both;
  }

  .corner-l {
    transform-origin: right center;
  }

  .corner-r {
    transform-origin: left center;
  }

  @keyframes tick-out {
    from {
      opacity: 0;
      transform: scaleX(0);
    }
    to {
      opacity: 1;
      transform: scaleX(1);
    }
  }

  /*
   * 字标：每个字母一块，延时逐个写在行内 style 上（1150ms 起、每个错开 45ms）。
   * padding-left 补上 letter-spacing 的尾巴，不然整行会视觉左偏一点。
   */
  .wordmark {
    margin-top: 20px;
    padding-left: 0.38em;
    font-size: 16px;
    font-weight: 600;
    line-height: 20px;
    letter-spacing: 0.38em;
    text-transform: lowercase;
    color: #ececec;
    white-space: nowrap;
  }

  .word-letter {
    display: inline-block;
    opacity: 0;
    animation: letter-in 0.55s cubic-bezier(0.6, 0, 0.3, 1) both;
  }

  @keyframes letter-in {
    from {
      opacity: 0;
      transform: translateY(10px);
    }
    to {
      opacity: 1;
      transform: translateY(0);
    }
  }

  .caption {
    margin-top: 8px;
    font-family: var(--font-mono);
    font-size: 11px;
    line-height: 16px;
    letter-spacing: 0.18em;
    color: rgba(236, 236, 236, 0.55);
    opacity: 0;
    animation: fade-in 0.7s ease 1.8s both;
  }

  /* 发丝进度线：1.75s 内从左填满，正好填完时开始退场 */
  .loadline {
    width: 168px;
    height: 1px;
    margin-top: 14px;
    background: rgba(255, 255, 255, 0.14);
    overflow: hidden;
  }

  .loadline-fill {
    display: block;
    height: 100%;
    background: #ececec;
    transform-origin: left center;
    animation: load-fill 1.75s cubic-bezier(0.65, 0, 0.35, 1) 0.4s both;
  }

  @keyframes load-fill {
    from {
      transform: scaleX(0);
    }
    to {
      transform: scaleX(1);
    }
  }

  @keyframes fade-in {
    from {
      opacity: 0;
    }
    to {
      opacity: 1;
    }
  }

  /* 右下角跳过提示：晚一点才出现，不抢开场；退场时立刻消失 */
  .skip-hint {
    position: absolute;
    right: 18px;
    bottom: 14px;
    font-family: var(--font-mono);
    font-size: 10px;
    letter-spacing: 0.14em;
    color: rgba(236, 236, 236, 0.4);
    opacity: 0;
    pointer-events: none;
    animation: fade-in 0.6s ease 1.9s both;
    transition: opacity 0.2s ease;
  }

  .splash.split .skip-hint {
    animation: none;
    opacity: 0;
  }

  /*
   * 减少动效：全局样式已经把所有动画压到瞬间完成，
   * 这里再把延时清零、给退场一个短的滑动过渡，避免面板直接瞬移。
   */
  .splash.reduced .half,
  .splash.reduced .stage-layer {
    transition-duration: 0.25s !important;
  }

  .splash.reduced .word-letter,
  .splash.reduced .caption,
  .splash.reduced .skip-hint {
    animation-delay: 0ms !important;
  }
</style>
