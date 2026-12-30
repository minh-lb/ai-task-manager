import assert from 'node:assert/strict';

export async function assertPersistedProject(response, expectedId, expectedName) {
  assert.equal(response.status, 200);
  const project = await response.json();
  assert.equal(project.id, expectedId);
  assert.equal(project.name, expectedName);
}
