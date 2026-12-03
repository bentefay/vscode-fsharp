import { exec } from './process.mjs';

const serializerOracle = 'treesitter::tests::serializer_shape_preserves_declarations_and_scopes_within_work_limit';

// This large positive extraction oracle retains its exact declarations/scopes,
// work limit AND production elapsed-time guard. Run it without competing Rust
// tests; it is not a throughput assertion under arbitrary harness contention.
// Timeout/work/depth/memory/cancellation refusal controls stay in the ordinary
// concurrent suite. Isolation does not guarantee a pass on an overloaded host:
// a timeout still fails this gate, without retries or increased parser limits.
export async function testSerializerExtraction(run = exec, log = console.log) {
  const output = await run('cargo', ['test', '-p', 'navigator-core', '--lib', '--locked', serializerOracle,
    '--', '--exact', '--format', 'pretty', '--color', 'never'], { capture: true });
  log(output);
  // A renamed, ignored or missing oracle must not become a successful zero-test
  // invocation, followed by a skip in the aggregate.
  if (!output.split('\n').includes(`test ${serializerOracle} ... ok`)
      || !/^test result: ok\. 1 passed; 0 failed; 0 ignored;/m.test(output)) {
    throw new Error('Required isolated serializer oracle did not run and pass exactly once.');
  }
}

export async function testNative(run = exec, log = console.log) {
  await testSerializerExtraction(run, log);
  await run('cargo', ['test', '--workspace', '--locked', '--', '--exact', '--skip', serializerOracle]);
}
