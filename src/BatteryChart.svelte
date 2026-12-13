<script lang="ts">
  import uPlot from 'uplot';
  import 'uplot/dist/uPlot.min.css';
  import type { BatteryPoint, Language } from './types';

  let { history, language, dark, singleKeyboard, swapSides, rangeMs, minMv, maxMv }: {
    history: BatteryPoint[];
    language: Language;
    dark: boolean;
    singleKeyboard: boolean;
    swapSides: boolean;
    rangeMs: number;
    minMv: number;
    maxMv: number;
  } = $props();

  let host: HTMLDivElement = $state()!;
  let plot: uPlot | undefined;

  const dateFormat = '{MM}/{DD}';
  const dateLine = `\n${dateFormat}`;
  const timeAxisValues: uPlot.Axis.Values = [
    [365 * 24 * 60 * 60, dateFormat, null, null, null, null, null, null, 1],
    [28 * 24 * 60 * 60, '{YYYY}/{MM}', '{YYYY}/{MM}', null, null, null, null, null, 0],
    [24 * 60 * 60, dateFormat, dateFormat, null, null, null, null, null, 0],
    [60 * 60, '{h}{aa}', dateLine, null, dateLine, null, null, null, 1],
    [60, '{h}:{mm}{aa}', dateLine, null, dateLine, null, null, null, 1],
    [1, ':{ss}', `${dateLine} {h}:{mm}{aa}`, null, `${dateLine} {h}:{mm}{aa}`, null, '\n{h}:{mm}{aa}', null, 1],
    [0.001, ':{ss}.{fff}', `${dateLine} {h}:{mm}{aa}`, null, `${dateLine} {h}:{mm}{aa}`, null, '\n{h}:{mm}{aa}', null, 1],
  ];

  function downsample(points: BatteryPoint[], maxPoints: number): BatteryPoint[] {
    const bucketSize = Math.ceil(points.length / maxPoints);
    if (bucketSize <= 1) return points;

    const sampled: BatteryPoint[] = [];
    for (let start = 0; start < points.length; start += bucketSize) {
      const bucket = points.slice(start, start + bucketSize);
      const selected = new Set<BatteryPoint>([bucket[0], bucket[bucket.length - 1]]);
      for (const side of ['left', 'right'] as const) {
        let minimum: BatteryPoint | undefined;
        let maximum: BatteryPoint | undefined;
        for (let index = 0; index < bucket.length; index++) {
          const point = bucket[index];
          const value = point[side];
          if (value !== null) {
            if (!minimum || value < minimum[side]!) minimum = point;
            if (!maximum || value > maximum[side]!) maximum = point;
          }
          if (index > 0 && (point[side] === null) !== (bucket[index - 1][side] === null)) {
            selected.add(bucket[index - 1]);
            selected.add(point);
          }
        }
        if (minimum) selected.add(minimum);
        if (maximum) selected.add(maximum);
      }
      sampled.push(...[...selected].sort((a, b) => a.at - b.at));
    }
    return sampled;
  }

  function data(
    points: BatteryPoint[],
    range: number,
    swap: boolean,
    maxPoints: number,
  ): { aligned: uPlot.AlignedData; start: number; end: number } | undefined {
    const latest = points.at(-1);
    if (!latest) return undefined;
    const end = latest.at / 1_000;
    const start = end - range / 1_000;
    const visible = downsample(
      points.filter((point) => point.at / 1_000 >= start && point.at / 1_000 <= end),
      maxPoints,
    );
    return {
      aligned: [
        visible.map((point) => point.at / 1_000),
        visible.map((point) => point[swap ? 'right' : 'left']),
        visible.map((point) => point[swap ? 'left' : 'right']),
      ],
      start,
      end,
    };
  }

  $effect(() => {
    if (!host) return;
    const left = language === 'ja' ? '左' : 'Left';
    const right = language === 'ja' ? '右' : 'Right';
    const ink = dark ? '#9db4c3' : '#4d6473';
    const grid = dark ? '#274151' : '#dbe5eb';
    const longRange = rangeMs >= 90 * 24 * 60 * 60 * 1_000;
    let voltageAxisHovered = false;
    const tooltip = document.createElement('div');
    tooltip.className = 'chart-tooltip';
    tooltip.style.display = 'none';
    const chart = new uPlot({
      width: Math.max(host.clientWidth, 250),
      height: 220,
      legend: { show: false },
      cursor: { drag: { x: false, y: false }, points: { size: 6 } },
      hooks: {
        setCursor: [(chart) => {
          const index = chart.cursor.idx;
          if (index === null || index === undefined) {
            tooltip.style.display = 'none';
            return;
          }
          const at = chart.data[0][index];
          const left = chart.data[1][index];
          const right = chart.data[2][index];
          const format = (value: number | null | undefined) => value === null || value === undefined
            ? (language === 'ja' ? '未取得' : 'Unavailable')
            : `${value}% (${Math.round(minMv + (maxMv - minMv) * value / 100)} mV)`;
          const timestamp = typeof at === 'number'
            ? new Date(at * 1_000).toLocaleString(language === 'ja' ? 'ja-JP' : 'en-US', {
              year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit',
            })
            : '';
          const leftLabel = singleKeyboard ? (language === 'ja' ? 'キーボード' : 'Keyboard') : (language === 'ja' ? '左' : 'Left');
          const rightLabel = language === 'ja' ? '右' : 'Right';
          tooltip.textContent = singleKeyboard
            ? `${timestamp}\n${leftLabel}: ${format(left)}`
            : `${timestamp}\n${leftLabel}: ${format(left)}\n${rightLabel}: ${format(right)}`;
          tooltip.style.display = 'block';
          const leftPx = (chart.cursor.left ?? 0) + 12;
          const topPx = (chart.cursor.top ?? 0) + 12;
          tooltip.style.left = `${Math.max(6, Math.min(leftPx, chart.over.clientWidth - tooltip.offsetWidth - 6))}px`;
          tooltip.style.top = `${Math.max(6, Math.min(topPx, chart.over.clientHeight - tooltip.offsetHeight - 6))}px`;
        }],
      },
      scales: { y: { range: [0, 100] } },
      axes: [
        {
          stroke: ink,
          grid: { stroke: grid },
          ticks: { stroke: grid },
          space: 50,
          values: timeAxisValues,
        },
        {
          stroke: ink,
          grid: { stroke: grid },
          ticks: { stroke: grid },
          side: 3,
          size: 68,
          values: (_plot, ticks) => ticks.map((value) => voltageAxisHovered
            ? `${Math.round(minMv + (maxMv - minMv) * value / 100)} mV`
            : `${value}%`),
        },
      ],
      series: [
        {},
        { label: left, stroke: dark ? '#69e0ba' : '#087f6a', width: 2, spanGaps: false },
        { label: right, stroke: dark ? '#72b9ff' : '#236dc1', width: 2, spanGaps: false },
      ],
    }, [[], [], []], host);
    chart.over.append(tooltip);
    plot = chart;
    const yAxis = chart.root.querySelectorAll<HTMLElement>('.u-axis')[1];
    const showVoltageAxis = () => {
      voltageAxisHovered = true;
      chart.redraw(true, true);
    };
    const showPercentAxis = () => {
      voltageAxisHovered = false;
      chart.redraw(true, true);
    };
    yAxis?.addEventListener('mouseenter', showVoltageAxis);
    yAxis?.addEventListener('mouseleave', showPercentAxis);
    const observer = new ResizeObserver(() => {
      chart.setSize({ width: Math.max(host.clientWidth, 250), height: 220 });
    });
    observer.observe(host);
    return () => {
      observer.disconnect();
      tooltip.remove();
      yAxis?.removeEventListener('mouseenter', showVoltageAxis);
      yAxis?.removeEventListener('mouseleave', showPercentAxis);
      chart.destroy();
      plot = undefined;
    };
  });

  $effect(() => {
    if (host && language && typeof dark === 'boolean') {
      const range = data(history, rangeMs, swapSides, Math.max(host.clientWidth * 2, 500));
      if (range) {
        plot?.setData(range.aligned);
        plot?.setScale('x', { min: range.start, max: range.end });
      } else {
        plot?.setData([[], [], []]);
      }
    }
  });
</script>

<div class="chart" bind:this={host}></div>

<style>
  .chart { min-width: 0; width: 100%; }
  :global(.chart-tooltip) {
    position: absolute;
    z-index: 10;
    padding: 6px 9px;
    border: 1px solid var(--line);
    border-radius: 6px;
    background: var(--surface);
    color: var(--ink);
    box-shadow: 0 3px 12px rgb(0 0 0 / 18%);
    font-family: inherit;
    font-size: 12px;
    line-height: 1.45;
    white-space: pre-line;
    pointer-events: none;
  }
</style>
