import React from 'react';
import {Composition} from 'remotion';
import {Film} from './Film';
import {Long, longTotal} from './Long';
import tl from '../public/timeline.json';
import {W, H, FPS} from './theme';
export const Root: React.FC = () => (
  <>
    <Composition id="Film" component={Film} width={W} height={H} fps={FPS} durationInFrames={Math.round(tl.total * FPS)} />
    <Composition id="Long" component={Long} width={W} height={H} fps={FPS} durationInFrames={Math.round(longTotal * FPS)} />
  </>
);
