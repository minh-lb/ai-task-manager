const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readFileSync } = require('node:fs');
const vm = require('node:vm');
const path = require('node:path');

const source = readFileSync(path.join(__dirname, '../app.js'), 'utf8');

function setup() {
  const cells = new Map();
  const storage = new Map();
  const ctx = vm.createContext({
    localStorage: { getItem: k => storage.get(k) ?? null, setItem: (k, v) => storage.set(k, v) },
    document: {
      documentElement: { classList: { toggle() {} } },
      getElementById(id) {
        if (!cells.has(id)) cells.set(id, { innerHTML: '', textContent: '', style: {} });
        return cells.get(id);
      },
      addEventListener() {}
    },
    window: {}, navigator: {}, clearTimeout() {}, setTimeout() { return 1; },
    FormData: class {
      constructor(form) { this.fields = form.fields; }
      [Symbol.iterator]() { return Object.entries(this.fields).flatMap(([k, v]) => Array.isArray(v) ? v.map(val => [k, val]) : [[k, v]])[Symbol.iterator](); }
      getAll(k) { return this.fields[k] ?? []; }
    }
  });
  vm.runInContext(source, ctx);
  const run = code => vm.runInContext(code, ctx);
  const json = code => JSON.parse(run('JSON.stringify(' + code + ')'));
  const newTask = (mode = 'workflow') => {
    run(`createTask({preventDefault(){},target:{fields:{title:'Implement login',project:'engineering-playground',repositoryIds:['engineering-frontend','engineering-backend'],mode:'${mode}',workflowIndex:'0',agent:'Developer',prompt:'Implement JWT login'}}});`);
    return json('tasks[0]');
  };
  return { run, json, newTask };
}

test('multi-repository task creates one pending Goal; Run cannot bypass approval', () => {
  const { newTask, run, json } = setup();
  const t = newTask();
  assert.equal(t.status, 'Awaiting approval');
  assert.deepEqual(t.repositoryIds, ['engineering-frontend', 'engineering-backend']);
  assert.equal(t.goal.version, 1);
  assert.equal(t.goal.state, 'pending');
  assert.equal(json('tasks.length'), 8);
  run(`act('${t.id}')`);
  assert.equal(json('tasks[0].status'), 'Awaiting approval');
  assert.equal(json('tasks[0].stepIndex'), 0);
});

test('goal revision versions pending draft; approved goal cannot be edited', () => {
  const { newTask, run, json } = setup();
  const t = newTask();
  run(`saveGoalEdit({preventDefault(){},target:{fields:{feedback:'Test expired refresh tokens'}}},'${t.id}',true)`);
  assert.equal(json('tasks[0].goal.version'), 2);
  assert.equal(json('tasks[0].goalHistory.length'), 1);
  assert.match(json('tasks[0].goal.criteria'), /expired refresh tokens/);
  run(`approveGoal('${t.id}',2)`);
  assert.equal(json('tasks[0].status'), 'Queued');
  assert.equal(json('tasks[0].goal.state'), 'approved');
  run(`saveGoalEdit({preventDefault(){},target:{fields:{feedback:'Bypass checks'}}},'${t.id}',true)`);
  assert.equal(json('tasks[0].goal.version'), 2);
  assert.doesNotMatch(json('tasks[0].goal.criteria'), /Bypass checks/);
});

test('workflow fails, retries and completes only after final Verify goal passes', () => {
  const { newTask, run, json } = setup();
  const t = newTask();
  run(`approveGoal('${t.id}',1);act('${t.id}');simulateStep('${t.id}',true);simulateStep('${t.id}',false)`);
  assert.equal(json('tasks[0].status'), 'Failed');
  assert.equal(json('tasks[0].stepIndex'), 1);
  run(`act('${t.id}');simulateStep('${t.id}',true);simulateStep('${t.id}',true)`);
  assert.equal(json('tasks[0].status'), 'Verifying');
  assert.notEqual(json('tasks[0].progress'), 100);
  run(`simulateStep('${t.id}',true)`);
  assert.equal(json('tasks[0].status'), 'Completed');
  assert.deepEqual(json('tasks[0].stepResults'), ['Passed','Passed','Passed','Passed']);
});

test('single Agent mode also requires goal approval and final verification', () => {
  const { newTask, run, json } = setup();
  const t = newTask('agent');
  assert.equal(t.workflow, null);
  assert.deepEqual(json('executionSteps(tasks[0])'), ['Developer', 'Verify goal']);
  run(`approveGoal('${t.id}',1);act('${t.id}');simulateStep('${t.id}',true)`);
  assert.equal(json('tasks[0].status'), 'Verifying');
  run(`simulateStep('${t.id}',true)`);
  assert.equal(json('tasks[0].status'), 'Completed');
});

test('stale goal approval cannot approve a newly revised draft', () => {
  const { newTask, run, json } = setup();
  const t = newTask();
  run(`saveGoalEdit({preventDefault(){},target:{fields:{feedback:'Review the new scope'}}},'${t.id}',true)`);
  run(`approveGoal('${t.id}',1)`);
  assert.equal(json('tasks[0].status'), 'Awaiting approval');
  assert.equal(json('tasks[0].goal.state'), 'pending');
  run(`approveGoal('${t.id}',2)`);
  assert.equal(json('tasks[0].status'), 'Queued');
});

test('task form rejects repository IDs outside the selected project', () => {
  const { run, json } = setup();
  run("createTask({preventDefault(){},target:{fields:{title:'Invalid scope',project:'engineering-playground',repositoryIds:['engineering-frontend','legacy-web-example'],mode:'workflow',workflowIndex:'0',prompt:'Implement'}}});");
  assert.equal(json('tasks.length'), 7);
});
