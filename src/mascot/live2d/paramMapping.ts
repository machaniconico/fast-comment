import type { MascotExpression } from '../../lib/ipc.ts';

const PRIORITY = ['nod', 'thinking', 'laugh', 'happy', 'surprised'] as const;
type Reaction = typeof PRIORITY[number];
type Face = Exclude<MascotExpression, 'neutral'>;

export interface Parameter {
  id: string;
  value: number;
  blend: 'add' | 'multiply' | 'overwrite';
}

const EXPRESSION_NAMES = {
  happy: 'exp_smile',
  laugh: 'exp_laugh',
  surprised: 'exp_surprise',
  sad: 'exp_sad3',
  angry: 'exp_angry',
  shy: 'exp_shy',
} as const;

type ExpressionName = typeof EXPRESSION_NAMES[keyof typeof EXPRESSION_NAMES];

export interface Rig {
  eyeBlink: string[];
  lipSync: string[];
  expressions: Partial<Record<ExpressionName, Parameter[]>>;
}

export const DEFAULT_RIG: Rig = { eyeBlink: [], lipSync: [], expressions: {} };

interface LipSync {
  utteranceId: string;
  amplitudes: number[];
  positionMs: number;
}

export interface MascotFrame {
  sequence: number;
  generation: number;
  expressionEpoch?: number;
  reactions: Reaction[];
  lipSync?: LipSync | null;
}

interface Timed<T> {
  value: T;
  startedAt: number;
}

export interface Animation {
  sequence: number;
  reaction?: Timed<Face | 'nod'>;
  lip?: Timed<LipSync | null>;
}

const NOD_MS = 420;
const EXPRESSION_MS = 1_100;
const SAMPLE_MS = 20;
const PEAK_NOISE_FLOOR = 0.03;
const PEAK_SPEECH_CEILING = 0.35;
const duration = (reaction: Face | 'nod') => reaction === 'nod' ? NOD_MS : EXPRESSION_MS;
const unit = (value: number) => Math.min(1, Math.max(0, value));

export function mapLive2dMouthOpen(amplitude: number): number {
  if (!Number.isFinite(amplitude)) return 0;
  return unit((amplitude - PEAK_NOISE_FLOOR) / (PEAK_SPEECH_CEILING - PEAK_NOISE_FLOOR));
}

export function acceptFrame(
  state: Animation, frame: MascotFrame, generation: number, now: number,
  expressionsEnabled = true, expressionEpoch?: number,
): Animation {
  if (frame.generation !== generation || frame.sequence <= state.sequence) return state;
  let reaction = state.reaction;
  let next = frame.reactions[0]; // Rust emits in descending priority order.
  if (!expressionsEnabled && reaction?.value !== 'nod') reaction = undefined;
  const allowExpressions = expressionsEnabled
    && (expressionEpoch === undefined || frame.expressionEpoch === undefined || frame.expressionEpoch === expressionEpoch);
  if (!allowExpressions && next) next = 'nod';
  if (next) {
    const active = reaction && now - reaction.startedAt < duration(reaction.value);
    const previous = PRIORITY.findIndex(value => value === reaction?.value);
    if (!active || PRIORITY.indexOf(next) > previous) reaction = { value: next, startedAt: now };
  }
  return {
    sequence: frame.sequence,
    reaction,
    lip: frame.lipSync === undefined ? state.lip : { value: frame.lipSync, startedAt: now },
  };
}

const FALLBACKS: Record<Face, readonly Parameter[]> = {
  happy: [{ id: 'ParamMouthForm', value: 1, blend: 'overwrite' }],
  laugh: [
    { id: 'ParamMouthForm', value: 1, blend: 'overwrite' },
    { id: 'ParamMouthOpenY', value: 0.55, blend: 'overwrite' },
  ],
  surprised: [
    { id: 'ParamEyeLOpen', value: 1.2, blend: 'overwrite' },
    { id: 'ParamEyeROpen', value: 1.2, blend: 'overwrite' },
    { id: 'ParamMouthOpenY', value: 0.4, blend: 'overwrite' },
  ],
  sad: [
    { id: 'ParamBrowLForm', value: -1, blend: 'overwrite' },
    { id: 'ParamBrowRForm', value: -1, blend: 'overwrite' },
  ],
  angry: [
    { id: 'ParamBrowLY', value: -1, blend: 'overwrite' },
    { id: 'ParamBrowRY', value: -1, blend: 'overwrite' },
  ],
  shy: [{ id: 'ParamCheek', value: 1, blend: 'overwrite' }],
  worried: [
    { id: 'ParamBrowLY', value: -0.6, blend: 'overwrite' },
    { id: 'ParamBrowRY', value: -0.6, blend: 'overwrite' },
    { id: 'ParamBrowLForm', value: -1, blend: 'overwrite' },
    { id: 'ParamBrowRForm', value: -1, blend: 'overwrite' },
  ],
  thinking: [
    { id: 'ParamBrowLY', value: -0.6, blend: 'overwrite' },
    { id: 'ParamBrowRY', value: -0.3, blend: 'overwrite' },
  ],
};

function expressionParameters(face: Face, rig: Rig): readonly Parameter[] {
  return face === 'thinking' || face === 'worried' ? FALLBACKS[face]
    : rig.expressions[EXPRESSION_NAMES[face]] ?? FALLBACKS[face];
}

function finitePeak(peak: number | undefined): number {
  return peak !== undefined && Number.isFinite(peak) ? peak : 0;
}

function mouthOpen(state: Animation, now: number): number | undefined {
  const lip = state.lip;
  if (!lip) return undefined;
  const envelope = lip.value;
  if (!envelope) return lip.startedAt >= (state.reaction?.startedAt ?? 0) ? 0 : undefined;
  const sample = (envelope.positionMs + Math.max(0, now - lip.startedAt)) / SAMPLE_MS;
  const index = Math.floor(sample);
  const first = finitePeak(envelope.amplitudes[index]);
  const second = finitePeak(envelope.amplitudes[index + 1]);
  return unit((first + (second - first) * (sample - index)) / 255);
}

export function mapParameters(state: Animation, rig: Rig, now: number, expressionsEnabled = true,
  defaultExpression: MascotExpression = 'neutral') {
  const reaction = state.reaction;
  const age = reaction ? now - reaction.startedAt : Infinity;
  const face = reaction?.value;
  const reactionWeight = expressionsEnabled && face && face !== 'nod' && age < EXPRESSION_MS
    ? Math.min(unit(age / 90), unit((EXPRESSION_MS - age) / 270)) : 0;
  const base = expressionsEnabled && defaultExpression !== 'neutral' ? defaultExpression : undefined;
  const active = face !== 'nod' && reactionWeight > 0 ? face : base;
  const seconds = now / 1000;

  return {
    face: active,
    expression: active ? expressionParameters(active, rig) : [],
    weight: reactionWeight || (base ? 1 : 0),
    nod: face === 'nod' && age >= 0 && age < NOD_MS
      ? -13 * Math.sin(Math.PI * age / NOD_MS) ** 2 : 0,
    blink: unit(Math.abs(seconds % 4 - 2) * 9),
    breath: 0.5 + Math.sin(seconds * 1.6) * 0.5,
    sway: Math.sin(seconds * 1.1) * 2,
    mouth: mouthOpen(state, now),
  };
}
