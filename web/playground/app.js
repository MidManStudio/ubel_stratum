// web/playground/app.js
// Multi-file VS Code-style IDE controller for the Ubel Stratum playground.

const STORAGE_KEY = 'ubel-playground-workspace-v1';

const STARTER_FILES = {
  'main.ubl': `// Multi-file Ubel Stratum playground
// Open math/vec2.ubl in the Explorer to edit the summoned module.
from math.vec2 summon [Vec2]

@cfg(not(build.test))
fn greet(label: string) void {
    println(label)
}

fn main() void {
    let origin = Vec2 {}
    let shifted = Vec2 { x = 10 }
    greet("Ubel Stratum multi-file playground")
    println(origin.x + origin.y)
    println(shifted.x + shifted.y)
}
`,
  'math/vec2.ubl': `package math.vec2

// Struct field defaults are evaluated per construction site.
pub struct Vec2 {
    pub x: int = 3
    pub y: int = 4
}
`,
};

const ERROR_PAGES = {
  LEX: 'lex',
  PARSE: 'parse',
  NAME: 'name',
  TYPE: 'type',
  TIER: 'tier',
  BORROW: 'ownership',
  MOVE: 'ownership',
  LIFETIME: 'ownership',
};

function normalizePath(raw) {
  return String(raw || '')
    .trim()
    .replace(/\\/g, '/')
    .replace(/^(\.\/|\/)+/, '')
    .replace(/\/+/g, '/');
}

function escapeHtml(text) {
  return String(text || '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;');
}

function codeLink(code) {
  const m = /^([A-Z]+)-(\d{3})$/.exec(code || '');
  if (!m) return escapeHtml(code || 'ERROR');
  const page = ERROR_PAGES[m[1]];
  if (!page) return escapeHtml(code);
  return `<a target="_blank" rel="noopener" href="/docs/latest/errors/${page}.html#${code.toLowerCase()}">${escapeHtml(code)}</a>`;
}

function linkifyText(text) {
  return escapeHtml(text).replace(/(error|warning)\[([A-Z]+)-(\d{3})\]/g, (all, kind, fam, num) => {
    const page = ERROR_PAGES[fam];
    if (!page) return all;
    const code = `${fam}-${num}`;
    return `${kind}[<a class="err-code" target="_blank" rel="noopener" href="/docs/latest/errors/${page}.html#${code.toLowerCase()}">${code}</a>]`;
  });
}

function loadWorkspace() {
  try {
    const raw = localStorage.getItem(STORAGE_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      if (parsed && parsed.files && typeof parsed.files === 'object' && Object.keys(parsed.files).length > 0) {
        const entry = parsed.files[parsed.entry] ? parsed.entry : Object.keys(parsed.files)[0];
        const openTabs = Array.isArray(parsed.openTabs)
          ? parsed.openTabs.filter((p) => Object.prototype.hasOwnProperty.call(parsed.files, p))
          : [entry];
        if (!openTabs.length) openTabs.push(entry);
        const active = parsed.files[parsed.active] ? parsed.active : openTabs[0];
        return { files: parsed.files, entry, openTabs, active };
      }
    }
  } catch {
    // Fall back to starter project if storage is unavailable or corrupted.
  }
  return {
    files: { ...STARTER_FILES },
    entry: 'main.ubl',
    openTabs: ['main.ubl', 'math/vec2.ubl'],
    active: 'main.ubl',
  };
}

function saveWorkspace(ws) {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(ws));
  } catch {
    // Ignore quota errors in restricted iframe environments.
  }
}

async function boot() {
  const ws = loadWorkspace();
  let wasmReady = false;
  let runProjectFn = null;
  let lastResult = null;
  let activePanel = 'output';
  const collapsedFolders = new Set();

  const workspaceEl = document.getElementById('ide-workspace');
  const treeEl = document.getElementById('file-tree');
  const tabBarEl = document.getElementById('tab-bar');
  const editorHostEl = document.getElementById('editor-host');
  const panelBodyEl = document.getElementById('panel-body');
  const runBtn = document.getElementById('run-btn');
  const statusDot = document.getElementById('status-dot');
  const statusStage = document.getElementById('status-stage');
  const statusEntry = document.getElementById('status-entry');
  const statusCounts = document.getElementById('status-counts');
  const statusCursor = document.getElementById('status-cursor');
  const problemsCountEl = document.getElementById('problems-count');

  const quickOpenModal = document.getElementById('quick-open-modal');
  const quickOpenInput = document.getElementById('quick-open-input');
  const quickOpenList = document.getElementById('quick-open-list');
  let quickOpenIdx = 0;

  const dialogModal = document.getElementById('dialog-modal');
  const dialogLabel = document.getElementById('dialog-label');
  const dialogInput = document.getElementById('dialog-input');
  const dialogOk = document.getElementById('dialog-ok');
  const dialogCancel = document.getElementById('dialog-cancel');
  let dialogResolve = null;

  function askText(label, initialValue) {
    return new Promise((resolve) => {
      dialogResolve = resolve;
      dialogLabel.textContent = label;
      dialogInput.value = initialValue || '';
      dialogModal.hidden = false;
      setTimeout(() => { dialogInput.focus(); dialogInput.select(); }, 0);
    });
  }

  function closeDialog(val) {
    dialogModal.hidden = true;
    const fn = dialogResolve;
    dialogResolve = null;
    if (fn) fn(val);
  }

  dialogOk.addEventListener('click', () => closeDialog(dialogInput.value));
  dialogCancel.addEventListener('click', () => closeDialog(null));
  dialogInput.addEventListener('keydown', (e) => {
    if (e.key === 'Enter') closeDialog(dialogInput.value);
    if (e.key === 'Escape') closeDialog(null);
  });

  const editor = window.UbelCM6.create({
    container: editorHostEl,
    onChange(path, text) {
      ws.files[path] = text;
      saveWorkspace(ws);
    },
    onRun() {
      executeRun();
    },
    onCursor(line, col) {
      statusCursor.textContent = `Ln ${line}, Col ${col}`;
    },
    onQuickOpen() {
      openQuickOpen();
    },
  });

  function fileCounts() {
    const counts = {};
    if (!lastResult) return counts;
    for (const d of lastResult.diagnostics || []) {
      const f = d.file || ws.entry;
      counts[f] = counts[f] || { err: 0, warn: 0 };
      counts[f].err += 1;
    }
    for (const w of lastResult.warnings || []) {
      const f = w.file || ws.entry;
      counts[f] = counts[f] || { err: 0, warn: 0 };
      counts[f].warn += 1;
    }
    return counts;
  }

  function openFileTab(path) {
    if (!Object.prototype.hasOwnProperty.call(ws.files, path)) return;
    if (!ws.openTabs.includes(path)) ws.openTabs.push(path);
    ws.active = path;
    editor.openFile(path, ws.files[path]);
    workspaceEl.classList.remove('drawer-open');
    saveWorkspace(ws);
    renderTabs();
    renderTree();
  }

  function closeFileTab(path) {
    const idx = ws.openTabs.indexOf(path);
    if (idx < 0) return;
    ws.openTabs.splice(idx, 1);
    if (ws.active === path) {
      const next = ws.openTabs[Math.min(idx, ws.openTabs.length - 1)] || Object.keys(ws.files)[0];
      if (next) {
        if (!ws.openTabs.includes(next)) ws.openTabs.push(next);
        ws.active = next;
        editor.openFile(next, ws.files[next]);
      }
    }
    saveWorkspace(ws);
    renderTabs();
    renderTree();
  }

  function renderTabs() {
    tabBarEl.innerHTML = '';
    for (const path of ws.openTabs) {
      const btn = document.createElement('button');
      btn.type = 'button';
      btn.className = 'editor-tab' + (path === ws.active ? ' active' : '');
      const base = path.split('/').pop();
      const title = document.createElement('span');
      title.textContent = base;
      title.title = path;
      btn.appendChild(title);
      if (path === ws.entry) {
        const tag = document.createElement('span');
        tag.className = 'entry-tag';
        tag.textContent = 'entry';
        btn.appendChild(tag);
      }
      if (ws.openTabs.length > 1) {
        const close = document.createElement('span');
        close.className = 'tab-close';
        close.textContent = 'x';
        close.title = `Close ${path}`;
        close.addEventListener('click', (e) => {
          e.stopPropagation();
          closeFileTab(path);
        });
        btn.appendChild(close);
      }
      btn.addEventListener('click', () => openFileTab(path));
      tabBarEl.appendChild(btn);
    }
  }

  function renderTree() {
    const counts = fileCounts();
    const paths = Object.keys(ws.files).sort();
    const root = { dirs: {}, files: [] };
    for (const p of paths) {
      const parts = p.split('/');
      let node = root;
      for (let i = 0; i < parts.length - 1; i++) {
        const seg = parts[i];
        if (!node.dirs[seg]) node.dirs[seg] = { dirs: {}, files: [] };
        node = node.dirs[seg];
      }
      node.files.push(p);
    }

    treeEl.innerHTML = '';
    function renderNode(node, prefix, depth) {
      for (const dir of Object.keys(node.dirs).sort()) {
        const fullDir = prefix ? `${prefix}/${dir}` : dir;
        const folderEl = document.createElement('div');
        folderEl.className = 'tree-folder';
        folderEl.style.paddingLeft = `${0.55 + depth * 0.75}rem`;
        const isClosed = collapsedFolders.has(fullDir);
        folderEl.textContent = `${isClosed ? '>' : 'v'} ${dir}/`;
        folderEl.addEventListener('click', () => {
          if (collapsedFolders.has(fullDir)) collapsedFolders.delete(fullDir);
          else collapsedFolders.add(fullDir);
          renderTree();
        });
        treeEl.appendChild(folderEl);
        if (!isClosed) renderNode(node.dirs[dir], fullDir, depth + 1);
      }

      for (const path of node.files) {
        const row = document.createElement('div');
        row.className = 'tree-file' + (path === ws.active ? ' active' : '');
        row.style.paddingLeft = `${0.75 + depth * 0.75}rem`;
        row.addEventListener('click', () => openFileTab(path));

        const name = document.createElement('span');
        name.className = 'tree-name';
        name.textContent = path.split('/').pop();
        name.title = path;
        row.appendChild(name);

        if (path === ws.entry) {
          const entryTag = document.createElement('span');
          entryTag.className = 'entry-tag';
          entryTag.textContent = 'entry';
          row.appendChild(entryTag);
        }

        const c = counts[path];
        if (c && c.err > 0) {
          const badge = document.createElement('span');
          badge.className = 'count-badge err';
          badge.textContent = String(c.err);
          row.appendChild(badge);
        } else if (c && c.warn > 0) {
          const badge = document.createElement('span');
          badge.className = 'count-badge warn';
          badge.textContent = String(c.warn);
          row.appendChild(badge);
        }

        const actions = document.createElement('span');
        actions.className = 'tree-row-actions';

        if (path !== ws.entry) {
          const setBtn = document.createElement('button');
          setBtn.type = 'button';
          setBtn.textContent = 'E';
          setBtn.title = 'Set as entry file';
          setBtn.addEventListener('click', (e) => {
            e.stopPropagation();
            ws.entry = path;
            statusEntry.textContent = `Entry: ${ws.entry}`;
            saveWorkspace(ws);
            renderTabs();
            renderTree();
          });
          actions.appendChild(setBtn);
        }

        const renBtn = document.createElement('button');
        renBtn.type = 'button';
        renBtn.textContent = 'R';
        renBtn.title = 'Rename file';
        renBtn.addEventListener('click', async (e) => {
          e.stopPropagation();
          const next = normalizePath(await askText('Rename file path:', path));
          if (!next || next === path) return;
          if (Object.prototype.hasOwnProperty.call(ws.files, next)) return;
          ws.files[next] = ws.files[path];
          delete ws.files[path];
          editor.renameFile(path, next);
          ws.openTabs = ws.openTabs.map((t) => (t === path ? next : t));
          if (ws.active === path) ws.active = next;
          if (ws.entry === path) ws.entry = next;
          statusEntry.textContent = `Entry: ${ws.entry}`;
          saveWorkspace(ws);
          renderTabs();
          renderTree();
        });
        actions.appendChild(renBtn);

        if (Object.keys(ws.files).length > 1) {
          const delBtn = document.createElement('button');
          delBtn.type = 'button';
          delBtn.textContent = 'x';
          delBtn.title = 'Delete file';
          delBtn.addEventListener('click', (e) => {
            e.stopPropagation();
            delete ws.files[path];
            editor.removeFile(path);
            ws.openTabs = ws.openTabs.filter((t) => t !== path);
            if (ws.entry === path) ws.entry = Object.keys(ws.files)[0];
            if (ws.active === path) {
              const fallback = ws.openTabs[0] || Object.keys(ws.files)[0];
              if (!ws.openTabs.includes(fallback)) ws.openTabs.push(fallback);
              ws.active = fallback;
              editor.openFile(fallback, ws.files[fallback]);
            }
            statusEntry.textContent = `Entry: ${ws.entry}`;
            saveWorkspace(ws);
            renderTabs();
            renderTree();
          });
          actions.appendChild(delBtn);
        }

        row.appendChild(actions);
        treeEl.appendChild(row);
      }
    }
    renderNode(root, '', 0);
  }

  function renderPanel() {
    document.querySelectorAll('.panel-tab').forEach((btn) => {
      btn.classList.toggle('active', btn.dataset.panel === activePanel);
    });
    if (!lastResult) {
      panelBodyEl.innerHTML = '<p class="placeholder">Press Run (or Ctrl/Cmd+Enter) to compile and run the project.</p>';
      return;
    }

    if (activePanel === 'problems') {
      const all = [
        ...(lastResult.diagnostics || []),
        ...(lastResult.warnings || []),
      ];
      if (!all.length) {
        panelBodyEl.innerHTML = '<p class="placeholder">No errors or warnings across loaded files.</p>';
        return;
      }
      panelBodyEl.innerHTML = '';
      for (const d of all) {
        const row = document.createElement('div');
        row.className = 'diag-row' + (d.severity === 'warning' ? ' warning' : '');
        const file = d.file || ws.entry;
        row.innerHTML = `
          <div class="diag-head">
            <span class="diag-code">${codeLink(d.code)}</span>
            <span class="diag-loc">${escapeHtml(file)}:${d.line || 1}:${d.column || 1}</span>
          </div>
          <div class="diag-msg">${escapeHtml(d.message)}</div>
          ${d.suggestion ? `<div class="diag-hint">Hint: ${escapeHtml(d.suggestion)}</div>` : ''}
        `;
        row.addEventListener('click', (e) => {
          if (e.target && e.target.tagName === 'A') return;
          if (Object.prototype.hasOwnProperty.call(ws.files, file)) {
            if (!ws.openTabs.includes(file)) ws.openTabs.push(file);
            ws.active = file;
            editor.goTo(file, ws.files[file], d.line || 1, d.column || 1);
            renderTabs();
            renderTree();
          }
        });
        panelBodyEl.appendChild(row);
      }
      return;
    }

    if (activePanel === 'raw') {
      let html = '';
      if (lastResult.diagnostics_text && lastResult.diagnostics_text.trim()) {
        html += `<pre class="raw-err">${linkifyText(lastResult.diagnostics_text)}</pre>`;
      }
      if (lastResult.warnings_text && lastResult.warnings_text.trim()) {
        html += `<pre class="raw-warn">${linkifyText(lastResult.warnings_text)}</pre>`;
      }
      if (!html) html = '<p class="placeholder">No raw diagnostic text.</p>';
      panelBodyEl.innerHTML = html;
      return;
    }

    // Output tab
    let html = '';
    if (lastResult.program_output !== null && lastResult.program_output !== undefined) {
      if (lastResult.program_output.length > 0) {
        html += `<pre class="program-output">${escapeHtml(lastResult.program_output)}</pre>`;
      } else if (lastResult.ok) {
        html += '<p class="placeholder">Program finished with no printed output.</p>';
      }
    } else if (lastResult.ok && !lastResult.ran_main) {
      html += `<p class="placeholder">Checked ${escapeHtml(String(lastResult.item_count ?? 0))} item(s) across ${lastResult.files_loaded.length} file(s) with no <code>fn main</code> to run.</p>`;
    }
    if (lastResult.runtime_error) {
      html += `<pre class="runtime-err">runtime error: ${escapeHtml(lastResult.runtime_error)}</pre>`;
    }
    if (!lastResult.ok && !lastResult.runtime_error) {
      const errCount = (lastResult.diagnostics || []).length;
      html += `<p class="placeholder">${errCount} compile error(s). Open the Problems tab to jump to each file.</p>`;
    }
    if (!html) {
      html = '<p class="placeholder">No output.</p>';
    }
    panelBodyEl.innerHTML = html;
  }

  function applyDiagnosticsToEditor(result) {
    const byFile = {};
    for (const d of result.diagnostics || []) {
      const f = d.file || ws.entry;
      (byFile[f] = byFile[f] || []).push(d);
    }
    for (const w of result.warnings || []) {
      const f = w.file || ws.entry;
      (byFile[f] = byFile[f] || []).push(w);
    }
    editor.setDiagnosticsByFile(byFile);
  }

  function executeRun() {
    if (!wasmReady || !runProjectFn) return;
    ws.files[ws.active] = editor.getValue(ws.active);
    saveWorkspace(ws);
    const payload = JSON.stringify(
      Object.entries(ws.files).map(([path, content]) => ({ path, content }))
    );
    try {
      const raw = runProjectFn(payload, ws.entry);
      lastResult = JSON.parse(raw);
    } catch (err) {
      lastResult = {
        stage: 'internal',
        ok: false,
        entry: ws.entry,
        files_loaded: [],
        diagnostics: [{
          code: 'WASM-001',
          severity: 'error',
          file: ws.entry,
          message: `Internal compiler error: ${err && err.message ? err.message : String(err)}`,
          line: 1,
          column: 1,
          start: 0,
          end: 0,
        }],
        warnings: [],
        cfg_errors: [],
        diagnostics_text: String(err),
        warnings_text: '',
        program_output: null,
        runtime_error: null,
      };
    }

    const errs = (lastResult.diagnostics || []).length;
    const warns = (lastResult.warnings || []).length;
    const total = errs + warns;
    problemsCountEl.textContent = total > 0 ? String(total) : '';
    statusDot.className = 'status-dot ' + (lastResult.ok ? 'ok' : 'fail');
    statusStage.textContent = `${lastResult.stage} (${lastResult.ok ? 'ok' : 'failed'})`;
    statusCounts.textContent = `${errs}E ${warns}W | ${(lastResult.files_loaded || []).length} file(s)`;
    statusEntry.textContent = `Entry: ${ws.entry}`;

    if (!lastResult.ok && !lastResult.runtime_error) activePanel = 'problems';
    else activePanel = 'output';

    applyDiagnosticsToEditor(lastResult);
    renderTree();
    renderPanel();
  }

  function openQuickOpen() {
    quickOpenModal.hidden = false;
    quickOpenInput.value = '';
    quickOpenIdx = 0;
    renderQuickOpen();
    setTimeout(() => quickOpenInput.focus(), 0);
  }

  function filteredQuickOpenPaths() {
    const q = quickOpenInput.value.trim().toLowerCase();
    const paths = Object.keys(ws.files).sort();
    if (!q) return paths;
    return paths.filter((p) => p.toLowerCase().includes(q));
  }

  function renderQuickOpen() {
    const matches = filteredQuickOpenPaths();
    quickOpenList.innerHTML = '';
    quickOpenIdx = Math.min(quickOpenIdx, Math.max(0, matches.length - 1));
    matches.forEach((p, idx) => {
      const li = document.createElement('li');
      if (idx === quickOpenIdx) li.className = 'selected';
      li.innerHTML = `<span>${escapeHtml(p)}</span>${p === ws.entry ? '<span class="entry-tag">entry</span>' : ''}`;
      li.addEventListener('click', () => {
        quickOpenModal.hidden = true;
        openFileTab(p);
      });
      quickOpenList.appendChild(li);
    });
  }

  quickOpenInput.addEventListener('input', () => { quickOpenIdx = 0; renderQuickOpen(); });
  quickOpenInput.addEventListener('keydown', (e) => {
    const matches = filteredQuickOpenPaths();
    if (e.key === 'ArrowDown') {
      e.preventDefault();
      quickOpenIdx = (quickOpenIdx + 1) % Math.max(1, matches.length);
      renderQuickOpen();
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      quickOpenIdx = (quickOpenIdx - 1 + Math.max(1, matches.length)) % Math.max(1, matches.length);
      renderQuickOpen();
    } else if (e.key === 'Enter' && matches[quickOpenIdx]) {
      quickOpenModal.hidden = true;
      openFileTab(matches[quickOpenIdx]);
    } else if (e.key === 'Escape') {
      quickOpenModal.hidden = true;
    }
  });
  quickOpenModal.addEventListener('click', (e) => {
    if (e.target === quickOpenModal) quickOpenModal.hidden = true;
  });

  // Wire UI buttons
  document.getElementById('new-file-btn').addEventListener('click', async () => {
    const raw = await askText('New file path (for example game/player.ubl):', 'module.ubl');
    const path = normalizePath(raw);
    if (!path) return;
    if (!Object.prototype.hasOwnProperty.call(ws.files, path)) {
      const pkg = path.replace(/\.ubl$/, '').replace(/\//g, '.');
      ws.files[path] = path.includes('/') ? `package ${pkg}\n\n` : '';
    }
    openFileTab(path);
  });

  document.getElementById('reset-ws-btn').addEventListener('click', () => {
    Object.keys(ws.files).forEach((k) => editor.removeFile(k));
    ws.files = { ...STARTER_FILES };
    ws.entry = 'main.ubl';
    ws.openTabs = ['main.ubl', 'math/vec2.ubl'];
    ws.active = 'main.ubl';
    lastResult = null;
    editor.clearDiagnostics();
    editor.openFile('main.ubl', ws.files['main.ubl']);
    statusEntry.textContent = `Entry: ${ws.entry}`;
    statusDot.className = 'status-dot';
    statusStage.textContent = 'ready';
    statusCounts.textContent = '';
    problemsCountEl.textContent = '';
    saveWorkspace(ws);
    renderTabs();
    renderTree();
    renderPanel();
  });

  document.getElementById('quick-open-btn').addEventListener('click', openQuickOpen);
  document.getElementById('files-toggle-btn').addEventListener('click', () => {
    workspaceEl.classList.toggle('drawer-open');
  });
  document.getElementById('drawer-scrim').addEventListener('click', () => {
    workspaceEl.classList.remove('drawer-open');
  });
  runBtn.addEventListener('click', executeRun);

  document.querySelectorAll('.panel-tab').forEach((btn) => {
    btn.addEventListener('click', () => {
      activePanel = btn.dataset.panel;
      renderPanel();
    });
  });

  // Initial UI render
  statusEntry.textContent = `Entry: ${ws.entry}`;
  editor.openFile(ws.active, ws.files[ws.active]);
  renderTabs();
  renderTree();
  renderPanel();

  // Helper to load every file of a multi-file package fixture together
  const packageSelect = document.getElementById('package-select');
  const packagesById = new Map();

  async function loadPackageFixture(pkg) {
    if (!pkg || !Array.isArray(pkg.files) || pkg.files.length === 0) return;
    const entries = await Promise.all(
      pkg.files.map(async (relPath) => {
        const res = await fetch(`./fixtures/packages/${pkg.id}/${relPath}`);
        if (!res.ok) throw new Error(`HTTP ${res.status} loading ${pkg.id}/${relPath}`);
        return [relPath, await res.text()];
      })
    );
    Object.keys(ws.files).forEach((k) => editor.removeFile(k));
    ws.files = {};
    for (const [relPath, text] of entries) {
      ws.files[relPath] = text;
    }
    const entry = ws.files[pkg.entry] !== undefined ? pkg.entry : entries[0][0];
    ws.entry = entry;
    const rest = entries.map(([p]) => p).filter((p) => p !== entry).sort().slice(0, 4);
    ws.openTabs = [entry, ...rest];
    ws.active = entry;
    lastResult = null;
    editor.clearDiagnostics();
    editor.openFile(entry, ws.files[entry]);
    statusEntry.textContent = `Entry: ${ws.entry}`;
    statusDot.className = 'status-dot';
    statusStage.textContent = 'loaded';
    statusCounts.textContent = `${entries.length} file(s)`;
    problemsCountEl.textContent = '';
    workspaceEl.classList.remove('drawer-open');
    saveWorkspace(ws);
    renderTabs();
    renderTree();
    renderPanel();
    if (wasmReady) executeRun();
  }

  let packageNames = [];
  try {
    const pkgResp = await fetch('./fixtures/packages.json');
    if (pkgResp.ok) {
      const pkgList = await pkgResp.json();
      if (Array.isArray(pkgList) && pkgList.length > 0) {
        packageSelect.innerHTML = '<option value="">Choose a package…</option><option value="__starter__">Starter (main + math/vec2)</option>';
        for (const pkg of pkgList) {
          packagesById.set(pkg.id, pkg);
          const opt = document.createElement('option');
          opt.value = pkg.id;
          opt.textContent = `${pkg.label} (${pkg.files.length} files)`;
          packageSelect.appendChild(opt);
          packageNames.push(`package:${pkg.id}`);
        }
        packageSelect.disabled = false;
      } else {
        packageSelect.innerHTML = '<option value="">No packages bundled</option>';
      }
    } else {
      packageSelect.innerHTML = '<option value="">Packages unavailable</option>';
    }
  } catch {
    packageSelect.innerHTML = '<option value="">Packages unavailable</option>';
  }

  packageSelect.addEventListener('change', async () => {
    const id = packageSelect.value;
    if (!id) return;
    if (id === '__starter__') {
      document.getElementById('reset-ws-btn').click();
      packageSelect.value = '';
      return;
    }
    const pkg = packagesById.get(id);
    if (!pkg) return;
    try {
      await loadPackageFixture(pkg);
    } catch (err) {
      panelBodyEl.innerHTML = `<pre class="runtime-err">Failed to load package ${escapeHtml(pkg.label)}: ${escapeHtml(err && err.message ? err.message : String(err))}</pre>`;
    }
  });

  // Load single-file test fixtures (plus package:* shortcuts) via shared picker
  const fxInput = document.getElementById('fixture-search');
  const fxList = document.getElementById('fixture-list');
  try {
    const resp = await fetch('./fixtures/manifest.json');
    if (!resp.ok) throw new Error('missing manifest');
    const manifest = await resp.json();
    const singleNames = Array.isArray(manifest) ? manifest : (manifest.fixtures || []);
    const allNames = [...packageNames, ...singleNames];
    if (window.UbelFixturePicker && allNames.length > 0) {
      const picker = window.UbelFixturePicker.create({
        input: fxInput,
        list: fxList,
        names: allNames,
        async onSelect(selected) {
          if (selected.startsWith('package:')) {
            const pkg = packagesById.get(selected.slice('package:'.length));
            if (pkg) {
              packageSelect.value = pkg.id;
              await loadPackageFixture(pkg);
            }
            return;
          }
          const r = await fetch(`./fixtures/${selected}`);
          if (!r.ok) return;
          const text = await r.text();
          const target = `fixtures/${selected}`;
          ws.files[target] = text;
          ws.entry = target;
          statusEntry.textContent = `Entry: ${ws.entry}`;
          if (!ws.openTabs.includes(target)) ws.openTabs.push(target);
          ws.active = target;
          editor.setFileContent(target, text);
          editor.openFile(target, text);
          saveWorkspace(ws);
          renderTabs();
          renderTree();
          if (wasmReady) executeRun();
        },
      });
      picker.setDisabled(false, 'Search fixtures or package:…');
    } else {
      fxInput.placeholder = 'Fixtures unavailable';
    }
  } catch {
    fxInput.placeholder = 'Fixtures unavailable';
  }

  // Load wasm playground bundle
  try {
    const wasmMod = await import('./ubel_stratum_wasm.js');
    await wasmMod.default();
    wasmMod.init_panic_hook();
    runProjectFn = wasmMod.run_project;
    wasmReady = true;
    runBtn.disabled = false;
    runBtn.textContent = 'Run';
    statusStage.textContent = 'ready';
    executeRun();
  } catch (err) {
    runBtn.textContent = 'WASM unavailable';
    statusDot.className = 'status-dot fail';
    statusStage.textContent = 'wasm load failed';
    panelBodyEl.innerHTML = `<pre class="runtime-err">Could not load ubel_stratum_wasm.js: ${escapeHtml(err && err.message ? err.message : String(err))}</pre>`;
  }
}

boot();
