import { BreathParameterData, CubismBreath } from '@cubism/effect/cubismbreath'
import { CubismFramework, LogLevel, Option } from '@cubism/live2dcubismframework'
import { CubismMatrix44 } from '@cubism/math/cubismmatrix44'
import { CubismUserModel } from '@cubism/model/cubismusermodel'
import { CubismShaderManager_WebGL, CubismShaderSet } from '@cubism/rendering/cubismshader_webgl'
import { mapLive2dMouthOpen } from './paramMapping'
import type { mapParameters, Rig } from './paramMapping'

export type LayoutInset = { right: number; bottom: number }

const shaderSources = import.meta.glob<string>(
  '../../../vendor/live2d-framework/Shaders/WebGL/*.{vert,frag}',
  { query: '?raw', import: 'default', eager: true }
)

const shaderSource = (name: string): string => {
  const source = Object.entries(shaderSources).find(([path]) => path.endsWith(`/${name}`))?.[1]
  if (!source) throw new Error(`Cubism shader is missing: ${name}`)
  return source
}

/** R5's shader registration accepts sources, avoiding its asynchronous URL fetch. */
const initializeShaders = (gl: WebGL2RenderingContext): void => {
  const manager = CubismShaderManager_WebGL.getInstance()
  manager.setGlContext(gl)
  const shader = manager.getShader(gl)
  if (shader._isShaderLoaded) return
  shader._vertShaderSrc = shaderSource('vertshadersrc.vert')
  shader._vertShaderSrcMasked = shaderSource('vertshadersrcmasked.vert')
  shader._vertShaderSrcSetupMask = shaderSource('vertshadersrcsetupmask.vert')
  shader._fragShaderSrcSetupMask = shaderSource('fragshadersrcsetupmask.frag')
  shader._fragShaderSrcPremultipliedAlpha = shaderSource('fragshadersrcpremultipliedalpha.frag')
  shader._fragShaderSrcMaskPremultipliedAlpha = shaderSource('fragshadersrcmaskpremultipliedalpha.frag')
  shader._fragShaderSrcMaskInvertedPremultipliedAlpha = shaderSource('fragshadersrcmaskinvertedpremultipliedalpha.frag')
  shader._vertShaderSrcCopy = shaderSource('vertshadersrccopy.vert')
  shader._fragShaderSrcCopy = shaderSource('fragshadersrccopy.frag')
  shader._fragShaderSrcColorBlend = shaderSource('fragshadersrccolorblend.frag')
  shader._fragShaderSrcAlphaBlend = shaderSource('fragshadersrcalphablend.frag')
  shader._vertShaderSrcBlend = shaderSource('vertshadersrcblend.vert')
  shader._fragShaderSrcBlend = shaderSource('fragshadersrcpremultipliedalphablend.frag')
  shader._shaderSets = Array.from({ length: shader._shaderCount }, () => new CubismShaderSet())
  shader.registerShader()
  assertShadersLinked(gl, shader)
  shader._isShaderLoaded = true
}

const assertShadersLinked = (gl: WebGL2RenderingContext, shader: { _shaderSets: { shaderProgram?: WebGLProgram }[] }): void => {
  for (const entry of shader._shaderSets) {
    // R5 deliberately leaves some blend combinations uncompiled.
    if (entry.shaderProgram === undefined) continue
    if (!entry.shaderProgram || !gl.getProgramParameter(entry.shaderProgram, gl.LINK_STATUS)) {
      throw new Error('Cubism shader link failed')
    }
  }
}

class Avatar extends CubismUserModel {
  private indices = new Map<string, number>();
  private eyes: number[] = [];
  private mouths: number[] = [];
  private lastNow: number | undefined;
  private bounds!: { minX: number; maxX: number; minY: number; maxY: number };
  private fitBounds(): void {
    let minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity
    for (let i = 0; i < this._model.getDrawableCount(); i += 1) {
      if (this._model.getDrawableOpacity(i) <= 0) continue
      const vertices = this._model.getDrawableVertices(i)
      for (let j = 0; j < vertices.length; j += 2) {
        minX = Math.min(minX, vertices[j]); maxX = Math.max(maxX, vertices[j])
        minY = Math.min(minY, vertices[j + 1]); maxY = Math.max(maxY, vertices[j + 1])
      }
    }
    if (![minX, minY, maxX, maxY].every(Number.isFinite) || maxX <= minX || maxY <= minY) {
      throw new Error('Model has no drawable vertices')
    }
    this.bounds = { minX, minY, maxX, maxY }
  }

  private fitScale(w: number, h: number): number {
    const b = this.bounds
    return 1.9 * Math.min(w / (b.maxX - b.minX), h / (b.maxY - b.minY))
  }

  layoutInset(gl: WebGL2RenderingContext, canvas: HTMLCanvasElement): LayoutInset {
    const w = gl.drawingBufferWidth
    const h = gl.drawingBufferHeight
    if (w <= 0 || h <= 0) return { right: 6, bottom: 6 }

    const b = this.bounds
    const scale = this.fitScale(w, h)
    const fracW = Math.min(1, Math.max(0, (b.maxX - b.minX) * scale / (2 * w)))
    const fracH = Math.min(1, Math.max(0, (b.maxY - b.minY) * scale / (2 * h)))
    const clientW = canvas.clientWidth
    const clientH = canvas.clientHeight
    return {
      right: Math.min(Math.max(6, clientW - 30), Math.max(6, Math.round(clientW * (1 - fracW) / 2) - 10)),
      bottom: Math.min(Math.max(6, clientH - 30), Math.max(6, Math.round(clientH * (1 - fracH) / 2) - 4))
    }
  }

  initialize(gl: WebGL2RenderingContext, moc: ArrayBuffer, images: ImageBitmap[],
    textures: WebGLTexture[], physics: ArrayBuffer | null, rig: Rig) {
    this.loadModel(moc, true);
    if (!this._model) throw new Error('moc3 ファイルを読み込めません');
    if (this._model.isBlendModeEnabled()) {
      const shader = CubismShaderManager_WebGL.getInstance().getShader(gl);
      shader.registerBlendShader();
      assertShadersLinked(gl, shader);
    }
    this.createRenderer(gl.drawingBufferWidth, gl.drawingBufferHeight);
    const renderer = this.getRenderer();
    renderer.startUp(gl);
    renderer.setIsPremultipliedAlpha(true);
    const limit = gl.getParameter(gl.MAX_TEXTURE_SIZE);
    images.forEach((image, i) => {
      if (image.width > limit || image.height > limit) throw new Error('テクスチャが大きすぎます');
      const texture = gl.createTexture();
      if (!texture) throw new Error('WebGL テクスチャを作成できません');
      textures.push(texture);
      gl.bindTexture(gl.TEXTURE_2D, texture);
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, image);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.LINEAR);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
      renderer.bindTexture(i, texture);
    });
    gl.bindTexture(gl.TEXTURE_2D, null);
    for (let index = 0; index < this._model.getParameterCount(); index++) {
      this.indices.set(this._model.getParameterId(index).getString(), index);
    }
    const resolveGroup = (preferred: string[], fallback: string[]) => {
      const resolve = (ids: string[]) => [...new Set(ids)].flatMap(id => {
        const index = this.indices.get(id);
        return index === undefined ? [] : [index];
      });
      const indices = resolve(preferred);
      return indices.length > 0 ? indices : resolve(fallback);
    };
    this.eyes = resolveGroup(rig.eyeBlink, ['ParamEyeLOpen', 'ParamEyeROpen']);
    this.mouths = resolveGroup(rig.lipSync, ['ParamMouthOpenY']);

    const ids = CubismFramework.getIdManager();
    this._breath = CubismBreath.create();
    this._breath.setParameters([
      { id: 'ParamAngleX', peak: 4, cycle: 4.1 },
      { id: 'ParamAngleY', peak: 2, cycle: 3.7 },
      { id: 'ParamBodyAngleX', peak: 1.5, cycle: 4.3 },
      { id: 'ParamBreath', peak: 0.5, cycle: 3.2 },
    ].flatMap(({ id, peak, cycle }) => {
      const index = this.indices.get(id);
      if (index === undefined) return [];
      const min = this._model.getParameterMinimumValue(index);
      const max = this._model.getParameterMaximumValue(index);
      const base = this._model.getParameterDefaultValue(index);
      if (![min, max, base].every(Number.isFinite) || max <= min || base < min || base > max) return [];
      const center = id === 'ParamBreath' ? (min + max) / 2 : base;
      const amplitude = Math.min(peak, center - min, max - center);
      if (amplitude <= 0) return [];
      return [new BreathParameterData(ids.getId(id), center - base, amplitude, cycle, 1)];
    }));

    this._model.saveParameters();
    if (physics) {
      try {
        const data = JSON.parse(new TextDecoder('utf-8', { fatal: true }).decode(physics));
        const fps: unknown = data?.Meta?.Fps;
        if (fps !== undefined && (typeof fps !== 'number' || !Number.isFinite(fps) || fps < 1 || fps > 240)) {
          throw new Error('物理演算の Meta.Fps は 1〜240 の有限数である必要があります');
        }
        const limits = {
          PhysicsSettingCount: 512,
          TotalInputCount: 4096,
          TotalOutputCount: 4096,
          VertexCount: 4096,
        };
        for (const [key, limit] of Object.entries(limits)) {
          const count: unknown = data?.Meta?.[key];
          if (count !== undefined && (typeof count !== 'number' || !Number.isSafeInteger(count) || count < 0 || count > limit)) {
            throw new Error(`物理演算の Meta.${key} は 0〜${limit} の整数である必要があります`);
          }
        }
        const settings = data?.PhysicsSettings;
        const settingCount = data?.Meta?.PhysicsSettingCount;
        if (!Array.isArray(settings) || settings.length > limits.PhysicsSettingCount ||
            (settingCount !== undefined && settings.length !== settingCount)) {
          throw new Error('物理演算の PhysicsSettings の形式または件数が不正です');
        }
        this.loadPhysics(physics, physics.byteLength);
        if (!this._physics) throw new Error('物理演算データを読み込めません');
        this._physics?.stabilization(this._model);
      } catch (error) {
        this._physics?.release();
        this._physics = null;
        this._model.loadParameters();
        console.warn('Live2D の物理演算を初期化できませんでした', error);
      }
    }
    this._model.update();
    this.fitBounds();
  }

  frame(gl: WebGL2RenderingContext, params: ReturnType<typeof mapParameters>, now: number) {
    const dt = this.lastNow === undefined ? 0 : Math.min(0.1, Math.max(0, (now - this.lastNow) / 1000));
    this.lastNow = now;
    this._model.loadParameters();
    if (!this._breath) {
      const breath = this.indices.get('ParamBreath');
      if (breath !== undefined) this._model.setParameterValueByIndex(breath, params.breath);
      const sway = this.indices.get('ParamBodyAngleX');
      if (sway !== undefined) this._model.setParameterValueByIndex(sway, params.sway);
    }
    for (const eye of this.eyes) this._model.setParameterValueByIndex(eye, 1);
    for (const parameter of params.expression) {
      const index = this.indices.get(parameter.id);
      if (index === undefined) continue;
      switch (parameter.blend) {
        case 'add': this._model.addParameterValueByIndex(index, parameter.value, params.weight); break;
        case 'multiply': this._model.multiplyParameterValueByIndex(index, parameter.value, params.weight); break;
        case 'overwrite': this._model.setParameterValueByIndex(index, parameter.value, params.weight); break;
      }
    }
    const pitch = this.indices.get('ParamAngleY');
    if (pitch !== undefined) this._model.addParameterValueByIndex(pitch, params.nod);
    for (const eye of this.eyes) this._model.multiplyParameterValueByIndex(eye, params.blink);
    // LipSync owns the mouth after expression blending, including a stop or silent sample.
    if (params.mouth !== undefined) {
      const mouthOpen = mapLive2dMouthOpen(params.mouth);
      for (const mouth of this.mouths) this._model.setParameterValueByIndex(mouth, mouthOpen);
    }
    this._breath?.updateParameters(this._model, dt);
    this._physics?.evaluate(this._model, dt);
    this._model.update();

    const w = gl.drawingBufferWidth, h = gl.drawingBufferHeight;
    const b = this.bounds;
    const scale = this.fitScale(w, h);
    const sx = scale / w, sy = scale / h;
    const matrix = new CubismMatrix44();
    matrix.setMatrix(new Float32Array([
      sx, 0, 0, 0, 0, sy, 0, 0, 0, 0, 1, 0,
      -(b.minX + b.maxX) * sx / 2, -(b.minY + b.maxY) * sy / 2, 0, 1
    ]));
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    gl.viewport(0, 0, w, h);
    gl.disable(gl.SCISSOR_TEST);
    gl.colorMask(true, true, true, true);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    const renderer = this.getRenderer();
    renderer.setMvpMatrix(matrix);
    renderer.setRenderState(null, [0, 0, w, h]);
    renderer.drawModel();
  }
}

// All asynchronous I/O finishes before acquiring the single mascot's Framework instance.
export function draw(canvas: HTMLCanvasElement, moc: ArrayBuffer, images: ImageBitmap[], physics: ArrayBuffer | null,
  signal: AbortSignal, rig: Rig, parameters: (now: number) => ReturnType<typeof mapParameters>,
  report: (message: string) => void, onLayout?: (inset: LayoutInset) => void) {
  const gl = canvas.getContext('webgl2', { alpha: true, premultipliedAlpha: true, antialias: true });
  if (!gl) throw new Error('WebGL2 が利用できません');
  const options = new Option();
  options.loggingLevel = LogLevel.LogLevel_Warning;
  if (!CubismFramework.startUp(options)) throw new Error('Cubism の起動に失敗しました');
  CubismFramework.initialize();
  const avatar = new Avatar();
  const textures: WebGLTexture[] = [];
  let frame = 0;
  let previousInset: LayoutInset | undefined;
  function resize() {
    const width = Math.max(1, Math.round(canvas.clientWidth * devicePixelRatio));
    const height = Math.max(1, Math.round(canvas.clientHeight * devicePixelRatio));
    if (canvas.width !== width) canvas.width = width;
    if (canvas.height !== height) canvas.height = height;
  }
  const updateLayout = () => {
    if (!onLayout || signal.aborted) return;
    const inset = avatar.layoutInset(gl, canvas);
    if (previousInset?.right === inset.right && previousInset.bottom === inset.bottom) return;
    previousInset = inset;
    onLayout(inset);
  };
  const observer = new ResizeObserver(() => {
    resize();
    updateLayout();
  });
  signal.addEventListener('abort', () => {
    observer.disconnect();
    cancelAnimationFrame(frame);
    try {
      avatar.release();
    } finally {
      for (const texture of textures) gl.deleteTexture(texture);
      const shader = CubismShaderManager_WebGL.getInstance().getShader(gl);
      if (shader) {
        for (const entry of shader._shaderSets ?? []) {
          if (entry?.shaderProgram) gl.deleteProgram(entry.shaderProgram);
        }
        shader._shaderSets = [];
        shader._isShaderLoaded = false;
      }
      CubismFramework.dispose();
    }
  }, { once: true });
  resize();
  initializeShaders(gl);
  avatar.initialize(gl, moc, images, textures, physics, rig);
  updateLayout();
  observer.observe(canvas);
  const tick = (now: number) => {
    if (signal.aborted || gl.isContextLost()) return;
    try {
      avatar.frame(gl, parameters(now), now);
      frame = requestAnimationFrame(tick);
    } catch (error) {
      if (!gl.isContextLost()) report(String(error));
    }
  };
  frame = requestAnimationFrame(tick);
}
