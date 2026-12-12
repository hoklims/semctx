const FixedTime = Date.parse(process.env.SEMCTX_FIXTURE_CAPTURED_AT);
const RealDate = globalThis.Date;
globalThis.Date = class FixtureDate extends RealDate {
  constructor(...parts) { super(...(parts.length > 0 ? parts : [FixedTime])); }
  static now() { return FixedTime; }
};
