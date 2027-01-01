// Rollup checks named imports before removing the disabled renderer.
class Unavailable {
  constructor() { throw new Error('CubismWebFramework 未同梱'); }
}
export {
  Unavailable as CubismFramework, Unavailable as Option, Unavailable as LogLevel,
  Unavailable as CubismUserModel, Unavailable as CubismMatrix44,
  Unavailable as CubismBreath, Unavailable as BreathParameterData,
  Unavailable as CubismShaderManager_WebGL, Unavailable as CubismShaderSet,
};
