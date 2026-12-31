/**
 * FIFO player for base64 WAV chunks sent by the VOICEVOX backend ('tts-audio').
 * The Audio element factory is injected for tests.
 */

export interface AudioLike {
  src: string;
  volume: number;
  currentTime?: number;
  onended: ((ev: Event) => unknown) | null;
  onerror: ((ev: Event | string) => unknown) | null;
  onplaying?: ((ev: Event) => unknown) | null;
  onwaiting?: ((ev: Event) => unknown) | null;
  onpause?: ((ev: Event) => unknown) | null;
  play(): Promise<void> | void;
  pause(): void;
}

export interface TtsAudioPayload {
  wavBase64: string;
  utteranceId: string;
  amplitudes?: number[];
}

type AudioItem = string | TtsAudioPayload;
type PlaybackStatus = 'playing' | 'waiting' | 'ended' | 'error' | 'canceled';

export interface TtsPlayback {
  utteranceId: string;
  status: PlaybackStatus;
  positionMs?: number;
}

export interface TtsAudioPlayer {
  setVolume(value: number): void;
  enqueue(payload: AudioItem): void;
  /** Stop current playback and drop everything queued. */
  cancel(): void;
  /** Number of pending (not yet started) items. */
  readonly pending: number;
}

export const DEFAULT_MAX_QUEUE = 50;

export function createTtsAudioPlayer(
  createAudio: () => AudioLike,
  maxQueue: number = DEFAULT_MAX_QUEUE,
  onPlayError?: (error: unknown) => void,
  onPlayback?: (playback: TtsPlayback) => void,
): TtsAudioPlayer {
  const cap = Number.isFinite(maxQueue) && maxQueue >= 1 ? Math.floor(maxQueue) : DEFAULT_MAX_QUEUE;
  const queue: AudioItem[] = [];
  let volume = 1;
  let current: { audio: AudioLike; item: AudioItem } | null = null;

  function detach(audio: AudioLike): void {
    audio.onended = null;
    audio.onerror = null;
    audio.onplaying = null;
    audio.onwaiting = null;
    audio.onpause = null;
  }

  function notify(item: AudioItem, status: PlaybackStatus, audio?: AudioLike): void {
    if (typeof item === 'string' || !onPlayback) return;
    const playback: TtsPlayback = { utteranceId: item.utteranceId, status };
    if (status === 'playing') {
      const seconds = audio?.currentTime ?? 0;
      playback.positionMs = Number.isFinite(seconds)
        ? Math.min(0xffffffff, Math.max(0, Math.round(seconds * 1000))) : 0;
    }
    try {
      onPlayback(playback);
    } catch (e) {
      console.warn('[ttsAudio] onPlayback threw', e);
    }
  }

  function reportError(error: unknown): void {
    if (!onPlayError) return;
    try {
      onPlayError(error);
    } catch (e) {
      console.warn('[ttsAudio] onPlayError threw', e);
    }
  }

  function playNext(): void {
    if (current) return;
    const next = queue.shift();
    if (next === undefined) return;
    notify(next, 'waiting');
    let audio: AudioLike;
    try {
      audio = createAudio();
    } catch (e) {
      console.warn('[ttsAudio] createAudio failed', e);
      notify(next, 'error');
      reportError(e);
      playNext();
      return;
    }
    const playing = { audio, item: next };
    current = playing;

    function finish(status: 'ended' | 'error', error?: unknown): void {
      if (current !== playing) return;
      detach(audio);
      current = null;
      notify(playing.item, status);
      if (status === 'error') reportError(error);
      playNext();
    }
    function update(status: 'playing' | 'waiting') {
      if (current === playing) notify(playing.item, status, audio);
    }
    audio.onended = () => finish('ended');
    audio.onerror = (ev) => finish('error', ev);
    const hasPlayingEvent = 'onplaying' in audio;
    audio.onplaying = () => update('playing');
    audio.onwaiting = audio.onpause = () => update('waiting');
    try {
      const wav = typeof next === 'string' ? next : next.wavBase64;
      audio.src = `data:audio/wav;base64,${wav}`;
      audio.volume = volume;
      const p = audio.play();
      if (p && typeof p.then === 'function') {
        p.then(
          () => { if (!hasPlayingEvent) update('playing'); },
          (e: unknown) => finish('error', e ?? new Error('play rejected')),
        );
      } else if (!hasPlayingEvent) {
        update('playing');
      }
    } catch (e) {
      finish('error', e ?? new Error('play threw'));
    }
  }

  return {
    setVolume(value): void {
      if (!Number.isFinite(value)) return;
      volume = Math.min(1, Math.max(0, value));
      if (current) current.audio.volume = volume;
    },
    enqueue(payload): void {
      if (typeof payload === 'string' ? !payload
        : !payload || typeof payload.wavBase64 !== 'string' || !payload.wavBase64
          || typeof payload.utteranceId !== 'string' || !payload.utteranceId) return;
      queue.push(payload);
      while (queue.length > cap) queue.shift();
      playNext();
    },
    cancel(): void {
      queue.length = 0;
      const previous = current;
      current = null;
      if (previous) {
        const { audio, item } = previous;
        detach(audio);
        notify(item, 'canceled');
        try {
          audio.pause();
        } catch (e) {
          console.warn('[ttsAudio] pause failed', e);
        }
      }
    },
    get pending(): number {
      return queue.length;
    },
  };
}
