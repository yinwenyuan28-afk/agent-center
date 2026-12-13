// 隔离集成测试。参数为已编译的 AgentCenter 路径，所有测试数据写在独立的临时用户目录中。
// 用 Node 模拟第三方 CLI 的文件输出和失败，不下载、不安装任何工具或 skill。
import { strict as assert } from 'node:assert';
import { spawnSync } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, symlinkSync, readFileSync, writeFileSync, realpathSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';

const exe = resolve(process.argv[2] || 'src-tauri/target/debug/agentcenter.exe');
const home = mkdtempSync(join(tmpdir(), 'skill-library-'));
const root = join(home, '.agents');
const fake = join(home, 'simulate-skills.mjs');
const lib = join(root, 'skills-library');
const lock = join(root, '.skill-lock.json');
const codex = join(home, '.codex/skills');
const cursor = join(home, '.cursor/skills');
console.log('测试用户目录', home);

/** 创建测试用原件，参数为父目录和名称，返回完整路径以便核对内容。 */
function skill(parent, name) {
  const path = join(parent, name);
  mkdirSync(path, { recursive: true });
  writeFileSync(join(path, 'SKILL.md'), name);
  return path;
}

/** 调用编译产物，参数为子命令、预期成功与否及环境变量，返回标准输出。 */
function run(args, ok = true, env = {}) {
  const result = spawnSync(exe, ['skills', ...args], {
    cwd: home, encoding: 'utf8', windowsHide: true,
    env: { ...process.env, AGENTCENTER_HOME: home, AGENTCENTER_SKILLS_CLI: fake, ...env },
  });
  assert.ifError(result.error);
  assert.equal(result.status === 0, ok, [args.join(' '), result.stdout, result.stderr].join('\n'));
  return result.stdout;
}

/** 对比实际路径和预期原件，排除误建副本。 */
function mounted(dir, name, expected) {
  assert.equal(existsSync(join(dir, name)), expected, dir + '/' + name);
  if (expected) assert.equal(realpathSync(join(dir, name)), realpathSync(join(lib, name)));
}

mkdirSync(codex, { recursive: true });
mkdirSync(cursor, { recursive: true });
skill(join(root, 'skills'), 'shared');
skill(join(root, 'skills-backup'), 'saved');
const legacy = skill(join(root, 'skills-mapping-cursor'), 'private');
// 旧目录连接会在移动后短暂失效，确认仍能按其原目标识别并重建。
symlinkSync(legacy, join(cursor, 'private'), process.platform === 'win32' ? 'junction' : 'dir');
writeFileSync(join(root, 'agentcenter.toml'), '[skills.tags]\nshared=["old"]\n[[skills.mappings]]\nskill="private"\nagents=["cursor"]\n');
assert.match(run(['sync', '--dry-run']), /停用/);
assert(!existsSync(lib));
run(['sync']);
assert.match(run(['sync']), /无需变更/);
for (const dir of [codex, cursor]) {
  mounted(dir, 'shared', true);
  mounted(dir, 'private', dir === cursor);
  mounted(dir, 'saved', false);
}
run(['scope', 'shared', 'exclude', '--agent', 'codex']);
mounted(codex, 'shared', false);
mounted(cursor, 'shared', true);
run(['scope', 'shared', 'allow'], false);
run(['scope', 'shared', 'allow', '--agent', 'unknown'], false);
run(['scope', 'shared', 'allow', '--agent', 'codex']);
mounted(codex, 'shared', true);
mounted(cursor, 'shared', false);
run(['scope', 'shared', 'disabled']);
mounted(codex, 'shared', false);
run(['scope', 'shared', 'common']);
mounted(cursor, 'shared', true);
assert.match(readFileSync(join(root, 'agentcenter.toml'), 'utf8'), /old/);

writeFileSync(fake, [
  "import { homedir } from 'node:os';",
  "import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';",
  "import { join } from 'node:path';",
  "import assert from 'node:assert/strict';",
  "assert.equal(homedir(), process.cwd());",
  "assert.equal(process.env.XDG_STATE_HOME, undefined);",
  "assert.equal(process.env.CODEX_HOME, undefined);",
  "const args = process.argv.slice(2);",
  "assert(args.includes('-g'));",
  "const root = join(homedir(), '.agents');",
  "const dir = join(root, 'skills/third');",
  "const lock = join(root, '.skill-lock.json');",
  "const file = join(dir, 'SKILL.md');",
  "if (args[0] === 'add') {",
  "  assert(args.includes('universal') && args.includes('third'));",
  "  mkdirSync(dir, {recursive:true});",
  "} else {",
  "  assert.equal(readFileSync(file, 'utf8'), 'add');",
  "  assert.equal(JSON.parse(readFileSync(lock)).skills.third.source,'org/demo');",
  "}",
  "writeFileSync(file,args[0]);",
  "writeFileSync(lock, JSON.stringify({version:3,skills:{third:{source:'org/demo',skillFolderHash:args[0]}}}));",
  "if (process.env.SIMULATE_FAILURE) process.exit(2);",
].join('\n'));
const add = ['add', 'org/demo', '--skill', 'third'];
run(add);
mounted(cursor, 'third', true);
mounted(codex, 'third', true);
assert(!existsSync(join(root, 'skills/third')));
run(add, false);
run(['scope', 'third', 'exclude', '--agent', 'cursor']);
const before = readFileSync(lock, 'utf8');
run(['check']);
run(['update', 'third'], false, { SIMULATE_FAILURE: '1' });
assert.equal(readFileSync(lock, 'utf8'), before);
assert.equal(readFileSync(join(lib, 'third/SKILL.md'), 'utf8'), 'add');
run(['update', 'third']);
assert.equal(readFileSync(join(codex, 'third/SKILL.md'), 'utf8'), 'update');
mounted(cursor, 'third', false);
assert.equal(JSON.parse(readFileSync(lock)).skills.third.skillFolderHash, 'update');
assert(!existsSync(join(root, 'backup/skills-running')));
mkdirSync(join(home, '.claude'));
run(['sync']);
mounted(join(home, '.claude/skills'), 'third', true);
// 手动运行原生工具留下的公共项需要经过下一次同步。
skill(join(root, 'skills'), 'outside');
run(['sync', '--dry-run']);
assert(!existsSync(join(lib, 'outside')));
run(['sync']);
mounted(codex, 'outside', true);
skill(cursor, 'scattered');
run(['private', 'add', 'scattered', '--agent', 'cursor']);
mounted(cursor, 'scattered', true);
mounted(codex, 'scattered', false);
skill(cursor, 'conflict');
skill(codex, 'conflict');
run(['private', 'add', 'conflict', '--agent', 'cursor'], false);
assert(existsSync(join(cursor, 'conflict/SKILL.md')));
assert(!existsSync(join(lib, 'conflict')));
const other = skill(cursor, 'third');
run(['sync'], false);
assert.equal(readFileSync(join(other, 'SKILL.md'), 'utf8'), 'third');
console.log('迁移、名单、停用、新 agent、安装、更新、失败保护、同名冲突检查通过。');
