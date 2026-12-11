import {Easing} from 'remotion';
export const theme = {
  c: {ink: '#0a0a0a', bone: '#f3f0e8', yellow: '#ffe500', card: '#141414', line: 'rgba(243,240,232,0.16)', dim: '#9b978d'},
  display: "'Bricolage Grotesque', sans-serif", text: "'Inter', sans-serif",
  ease: {out: Easing.bezier(0.16, 1, 0.3, 1), inOut: Easing.bezier(0.65, 0, 0.35, 1)},
  spring: {snappy: {damping: 16, stiffness: 170, mass: 0.6}, smooth: {damping: 22, stiffness: 90, mass: 1}},
} as const;
export const W = 1920, H = 1080, FPS = 30;
