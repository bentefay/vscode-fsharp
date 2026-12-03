import { test } from 'node:test';
import assert from 'node:assert/strict';
import { testNative, testSerializerExtraction } from '../cli/lib/native-tests.mjs';

const oracle = 'treesitter::tests::serializer_shape_preserves_declarations_and_scopes_within_work_limit';
const passed = `running 1 test\ntest ${oracle} ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 480 filtered out; finished in 0.20s`;

test('native aggregate awaits exact positive oracle, then runs all other tests at default concurrency', async () => {
  const calls = [], logs = [];
  await testNative(async (command, args, options) => {
    calls.push({ command, args, options });
    if (calls.length === 1) {
      await new Promise(resolve => setImmediate(resolve));
      assert.equal(calls.length, 1, 'No concurrent aggregate while the oracle is running');
      return passed;
    }
  }, output => logs.push(output));
  assert.deepEqual(calls, [
    { command: 'cargo', args: ['test', '-p', 'navigator-core', '--lib', '--locked', oracle, '--', '--exact', '--format', 'pretty', '--color', 'never'], options: { capture: true } },
    { command: 'cargo', args: ['test', '--workspace', '--locked', '--', '--exact', '--skip', oracle], options: undefined },
  ]);
  assert.deepEqual(logs, [passed]);
});

test('isolated oracle failure is propagated without retry or launching the aggregate', async () => {
  let calls = 0;
  const failure = new Error('Syntax parse exceeded its time budget');
  await assert.rejects(testNative(async () => { calls++; throw failure; }, () => {}), error => error === failure);
  assert.equal(calls, 1);
});

for (const [label, output] of [
  ['missing', 'test result: ok. 0 passed; 0 failed; 0 ignored;'],
  ['ignored', `test ${oracle} ... ignored\ntest result: ok. 0 passed; 0 failed; 1 ignored;`],
  ['wrong test', passed.replace(`test ${oracle} ... ok`, 'test different_oracle ... ok')],
  ['extra test', passed.replace('1 passed;', '2 passed;')],
  ['failure summary', passed.replace('0 failed;', '1 failed;')],
]) {
  test(`${label} cannot silently remove the serializer oracle from the aggregate`, async () => {
    let calls = 0;
    await assert.rejects(testNative(async () => { calls++; return output; }, () => {}), /did not run and pass exactly once/);
    assert.equal(calls, 1);
  });
}

test('remaining suite failure is propagated without retry', async () => {
  let calls = 0;
  const failure = new Error('timeout/work refusal control failed');
  await assert.rejects(testNative(async () => { if (++calls === 1) return passed; throw failure; }, () => {}), error => error === failure);
  assert.equal(calls, 2);
});

test('focused extraction route uses the same verified single-test contract', async () => {
  let calls = 0;
  await testSerializerExtraction(async () => { calls++; return passed; }, () => {});
  assert.equal(calls, 1);
});
