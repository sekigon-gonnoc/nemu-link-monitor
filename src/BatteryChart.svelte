<script lang="ts">
  import uPlot from 'uplot';
  import 'uplot/dist/uPlot.min.css';
  import type { BatteryPoint, Language, ChartGroup } from './types';

  let { groups, language, dark, rangeMs }: {
    groups: ChartGroup[];
    language: Language;
    dark: boolean;
    rangeMs: number;
  } = $props();

  type Line = { label: string; color: string; min: number; max: number };
  let configuration = $derived(JSON.stringify(groups.flatMap(group => group.lines.map(line => ({
    label: line.label, color: line.color,
    min: group.profile.batteryMinMv, max: group.profile.batteryMaxMv,
  })))));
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

  $effect(() => {
    if (!host) return;
    const lines: Line[] = JSON.parse(configuration);
    const { min: minMv, max: maxMv } = lines[0];
    const commonRange = lines.every(line => line.min === minMv && line.max === maxMv);
    const ink = dark ? '#9db4c3' : '#4d6473';
    const grid = dark ? '#274151' : '#dbe5eb';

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
          const timestamp = typeof at === 'number'
            ? new Date(at * 1_000).toLocaleString(language === 'ja' ? 'ja-JP' : 'en-US', {
              year: 'numeric', month: '2-digit', day: '2-digit', hour: '2-digit', minute: '2-digit',
            })
            : '';
          const rows = lines.map(({ label, min, max }, i) => {
            // uPlot.join leaves undefined at other devices' timestamps. Never cross an explicit disconnect.
            const values = chart.data[i + 1];
            let j = index;
            while (j > 0 && values[j] === undefined) j--;
            const value = values[j];
            const reading = value == null || at - chart.data[0][j] > 360
              ? (language === 'ja' ? '未取得' : 'Unavailable')
              : `${value}% (${Math.round(min + (max - min) * value / 100)} mV)`;
            return `${label}: ${reading}`;
          });
          tooltip.textContent = [timestamp, ...rows].join('\n');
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
      series: [{}, ...lines.map(line => ({
        label: line.label, stroke: line.color, width: 2, spanGaps: false,
      }))],
    }, [[], ...lines.map(() => [])], host);
    chart.over.append(tooltip);
    plot = chart;
    const yAxis = chart.root.querySelectorAll<HTMLElement>('.u-axis')[1];
    const showVoltageAxis = () => {
      voltageAxisHovered = commonRange;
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
    if (!host || !configuration || !language || typeof dark !== 'boolean') return;
    const end = Math.max(...groups.map(group => group.points.at(-1)!.at));
    const start = end - rangeMs;
    const tables = groups.map(({ points, lines }): uPlot.AlignedData => {
      const visible = downsample(points.filter(p => p.at >= start), Math.max(host.clientWidth * 2, 500));
      return [visible.map(p => p.at / 1000), ...lines.map(line => visible.map(p => p[line.key]))];
    });
    plot?.setData(uPlot.join(tables));
    plot?.setScale('x', { min: start / 1000, max: end / 1000 });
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
