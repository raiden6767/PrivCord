import tl from '../public/timeline.json';
import {FPS} from './theme';
export type Line = {id: string; text: string; start: number; vo: number; dur: number};
export const lines = tl.lines as Line[];
export const total = tl.total;
export const line = (id: string) => lines.find((l) => l.id === id)!;
export const fr = (s: number) => Math.round(s * FPS);
/** seconds at which word `i` of a line is spoken (character-proportional, with a short pause after punctuation) */
export const words = (l: Line) => {
  const ws = l.text.split(/\s+/); const wt = ws.map((w) => w.length + (/[.,:?]$/.test(w) ? 6 : 0)); const sum = wt.reduce((a, b) => a + b, 0);
  let acc = 0; return ws.map((w, i) => { const t = l.vo + (acc / sum) * l.dur; acc += wt[i]; return {w, t}; });
};
export const wordT = (id: string, i: number) => words(line(id))[i].t;
