<script lang="ts">
  import uPlot from 'uplot';
  import 'uplot/dist/uPlot.min.css';
  import type { BatteryPoint, Language } from './types';

  let { history, language, dark, swapSides, rangeMs }: {
    history: BatteryPoint[];
    language: Language;
    dark: boolean;
    swapSides: boolean;
    rangeMs: number;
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
    const chart = new uPlot({
      width: Math.max(host.clientWidth, 250),
      height: 220,
      legend: { show: false },
      cursor: { drag: { x: false, y: false }, points: { size: 6 } },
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
          size: 46,
          values: (_plot, ticks) => ticks.map((value) => `${value}%`),
        },
      ],
      series: [
        {},
        { label: left, stroke: dark ? '#69e0ba' : '#087f6a', width: 2, spanGaps: false },
        { label: right, stroke: dark ? '#72b9ff' : '#236dc1', width: 2, spanGaps: false },
      ],
    }, [[], [], []], host);
    plot = chart;
    const observer = new ResizeObserver(() => {
      chart.setSize({ width: Math.max(host.clientWidth, 250), height: 220 });
    });
    observer.observe(host);
    return () => {
      observer.disconnect();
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
</style>
