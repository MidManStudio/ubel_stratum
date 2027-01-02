// web/playground/editor.mjs
// CodeMirror 6 wrapper for the multi-file Ubel Stratum playground.
// Reuses `window.UbelSyntax.defineCodeMirrorMode` so token classification
// stays in one place (`web/shared/ubel-highlight.js`) and colours stay live
// via `--ubl-*` CSS variables (`web/shared/ubel-syntax-theme.js`).

import { EditorState, Compartment } from '@codemirror/state';
import {
  EditorView,
  keymap,
  lineNumbers,
  highlightActiveLine,
  highlightActiveLineGutter,
  drawSelection,
  rectangularSelection,
} from '@codemirror/view';
import {
  defaultKeymap,
  history,
  historyKeymap,
  indentWithTab,
} from '@codemirror/commands';
import {
  StreamLanguage,
  HighlightStyle,
  syntaxHighlighting,
  bracketMatching,
  indentOnInput,
  foldGutter,
  foldKeymap,
} from '@codemirror/language';
import { searchKeymap, highlightSelectionMatches } from '@codemirror/search';
import { setDiagnostics as cmSetDiagnostics, lintGutter } from '@codemirror/lint';
import { tags as t } from '@lezer/highlight';

const UBEL_TOKEN_TABLE = {
  'ubl-keyword': t.keyword,
  'ubl-type': t.typeName,
  'ubl-tier': t.strong,
  'ubl-string': t.string,
  'ubl-number': t.number,
  'ubl-comment': t.comment,
  'ubl-attr': t.meta,
  'ubl-fn': t.function(t.variableName),
  'ubl-const': t.constant(t.variableName),
};

function buildUbelLanguage() {
  let captured = null;
  if (typeof window !== 'undefined' && window.UbelSyntax && typeof window.UbelSyntax.defineCodeMirrorMode === 'function') {
    const shim = {
      defineMode(_name, factory) {
        captured = factory({});
      },
      defineMIME() {},
    };
    window.UbelSyntax.defineCodeMirrorMode(shim);
  }
  const parser = captured || {
    startState() { return {}; },
    token(stream) { stream.skipToEnd(); return null; },
  };
  return StreamLanguage.define({
    name: 'ubel',
    startState: () => (parser.startState ? parser.startState() : {}),
    copyState: (s) => (s ? JSON.parse(JSON.stringify(s)) : {}),
    token: (stream, state) => parser.token(stream, state),
    languageData: {
      commentTokens: { line: '//', block: { open: '/*', close: '*/' } },
      closeBrackets: { brackets: ['(', '[', '{', '"', "'"] },
    },
    tokenTable: UBEL_TOKEN_TABLE,
  });
}

const ubelHighlight = HighlightStyle.define([
  { tag: t.keyword, color: 'var(--ubl-keyword, #81a1c1)' },
  { tag: t.typeName, color: 'var(--ubl-type, #8fbcbb)' },
  { tag: t.strong, color: 'var(--ubl-tier, #bf616a)', fontWeight: '600' },
  { tag: t.string, color: 'var(--ubl-string, #ebcb8b)' },
  { tag: t.number, color: 'var(--ubl-number, #C9A46A)' },
  { tag: t.comment, color: 'var(--ubl-comment, #6b7a99)', fontStyle: 'italic' },
  { tag: t.meta, color: 'var(--ubl-attr, #b48ead)' },
  { tag: t.function(t.variableName), color: 'var(--ubl-fn, #88c0d0)' },
  { tag: t.constant(t.variableName), color: 'var(--ubl-const, #d08770)' },
]);

const ubelTheme = EditorView.theme({
  '&': {
    height: '100%',
    backgroundColor: 'var(--ubl-bg, #211D19)',
    color: 'var(--ubl-text, #EDE6DA)',
    fontFamily: 'var(--font-mono)',
    fontSize: '13.5px',
  },
  '.cm-scroller': {
    overflow: 'auto',
    fontFamily: 'var(--font-mono)',
    lineHeight: '1.55',
  },
  '.cm-content': {
    padding: '10px 0',
    caretColor: 'var(--ubl-text, #EDE6DA)',
  },
  '.cm-gutters': {
    backgroundColor: 'var(--ubl-bg, #211D19)',
    color: 'var(--text-muted, #9C9284)',
    borderRight: '1px solid var(--border, #3A342C)',
  },
  '.cm-activeLine': {
    backgroundColor: 'rgba(128, 128, 128, 0.10)',
  },
  '.cm-activeLineGutter': {
    backgroundColor: 'rgba(128, 128, 128, 0.14)',
    color: 'var(--text, #EDE6DA)',
  },
  '.cm-selectionBackground, ::selection': {
    backgroundColor: 'rgba(201, 164, 106, 0.25) !important',
  },
  '.cm-cursor': {
    borderLeftColor: 'var(--ubl-text, #EDE6DA)',
    borderLeftWidth: '2px',
  },
  '.cm-matchingBracket': {
    outline: '1px solid var(--ubl-keyword, #81a1c1)',
    backgroundColor: 'rgba(129, 161, 193, 0.18)',
  },
  '.cm-lintRange-error': {
    backgroundImage: 'none',
    textDecoration: 'underline wavy var(--fail, #C24B3F)',
    textUnderlineOffset: '2px',
  },
  '.cm-lintRange-warning': {
    backgroundImage: 'none',
    textDecoration: 'underline wavy var(--tok, #C9A46A)',
    textUnderlineOffset: '2px',
  },
  '.cm-tooltip': {
    backgroundColor: '#1F1B17',
    color: '#F5EFE6',
    border: '1px solid #4A4238',
    borderRadius: '6px',
    boxShadow: '0 8px 24px rgba(0, 0, 0, 0.55)',
  },
  '.cm-tooltip.cm-tooltip-lint': {
    backgroundColor: '#1F1B17',
    color: '#F5EFE6',
    border: '1px solid #4A4238',
    borderRadius: '6px',
    padding: '0',
    overflow: 'hidden',
  },
  '.cm-tooltip-section:not(:first-child)': {
    borderTop: '1px solid #3A342C',
  },
  '.cm-diagnostic': {
    backgroundColor: '#1F1B17',
    color: '#F5EFE6',
    padding: '8px 10px',
    fontFamily: 'var(--font-mono)',
    fontSize: '12.5px',
    lineHeight: '1.45',
  },
  '.cm-diagnostic-error': {
    borderLeft: '4px solid #FF8A80',
  },
  '.cm-diagnostic-warning': {
    borderLeft: '4px solid #F7D48C',
  },
  '.cm-diagnosticText': {
    color: '#F5EFE6',
  },
  '.cm-diagnosticSource': {
    display: 'inline-block',
    marginTop: '4px',
    padding: '1px 6px',
    borderRadius: '4px',
    fontSize: '11px',
    fontWeight: '600',
    opacity: '1',
    backgroundColor: 'rgba(255, 138, 128, 0.16)',
    color: '#FFB4AD',
  },
  '.cm-diagnostic-warning .cm-diagnosticSource': {
    backgroundColor: 'rgba(247, 212, 140, 0.18)',
    color: '#F7D48C',
  },
  '.cm-diagnosticAction': {
    backgroundColor: '#2A2520',
    color: '#F5EFE6',
    border: '1px solid #4A4238',
  },
  '.cm-panel.cm-panel-lint ul [aria-selected]': {
    backgroundColor: '#2A2520',
    color: '#F5EFE6',
  },
  '.cm-panels': {
    backgroundColor: 'var(--panel, #211D19)',
    color: 'var(--text, #EDE6DA)',
    borderColor: 'var(--border, #3A342C)',
  },
  '.cm-textfield': {
    backgroundColor: 'var(--panel-alt, #2A2520)',
    color: 'var(--text, #EDE6DA)',
    border: '1px solid var(--border, #3A342C)',
  },
  '.cm-button': {
    backgroundImage: 'none',
    backgroundColor: 'var(--panel-alt, #2A2520)',
    color: 'var(--text, #EDE6DA)',
    border: '1px solid var(--border, #3A342C)',
  },
}, { dark: true });

function toCmDiagnostics(doc, items) {
  const len = doc.length;
  const out = [];
  for (const d of items || []) {
    let from = 0;
    let to = 0;
    if (typeof d.start === 'number' && typeof d.end === 'number' && d.end >= d.start) {
      from = Math.min(Math.max(0, d.start), len);
      to = Math.min(Math.max(from, d.end), len);
    } else if (typeof d.line === 'number' && d.line >= 1 && d.line <= doc.lines) {
      const lineObj = doc.line(d.line);
      from = Math.min(lineObj.from + Math.max(0, (d.column || 1) - 1), lineObj.to);
      to = lineObj.to;
    }
    if (to === from && from < len) to = from + 1;
    out.push({
      from,
      to,
      severity: d.severity === 'warning' ? 'warning' : 'error',
      source: d.code || 'ubel',
      message: d.suggestion ? `${d.message}\nHint: ${d.suggestion}` : d.message,
    });
  }
  return out;
}

window.UbelCM6 = {
  create({ container, onChange, onRun, onCursor, onQuickOpen }) {
    const langComp = new Compartment();
    const ubelLang = buildUbelLanguage();
    const states = new Map();
    const pendingDiags = new Map();
    let activePath = null;

    function makeExtensions() {
      return [
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightActiveLine(),
        foldGutter(),
        lintGutter(),
        history(),
        drawSelection(),
        rectangularSelection(),
        indentOnInput(),
        bracketMatching(),
        highlightSelectionMatches(),
        syntaxHighlighting(ubelHighlight),
        langComp.of(ubelLang),
        ubelTheme,
        keymap.of([
          { key: 'Mod-Enter', run: () => { if (onRun) onRun(); return true; } },
          { key: 'Mod-p', preventDefault: true, run: () => { if (onQuickOpen) onQuickOpen(); return true; } },
          { key: 'Mod-s', preventDefault: true, run: () => { if (onRun) onRun(); return true; } },
          indentWithTab,
          ...defaultKeymap,
          ...historyKeymap,
          ...foldKeymap,
          ...searchKeymap,
        ]),
        EditorView.updateListener.of((update) => {
          if (!activePath) return;
          if (update.docChanged) {
            states.set(activePath, update.state);
            if (onChange) onChange(activePath, update.state.doc.toString());
          }
          if (update.selectionSet || update.docChanged) {
            const head = update.state.selection.main.head;
            const line = update.state.doc.lineAt(head);
            if (onCursor) onCursor(line.number, head - line.from + 1);
          }
        }),
      ];
    }

    const view = new EditorView({
      state: EditorState.create({ doc: '', extensions: makeExtensions() }),
      parent: container,
    });

    function ensureState(path, content) {
      let st = states.get(path);
      if (!st) {
        st = EditorState.create({ doc: content ?? '', extensions: makeExtensions() });
        states.set(path, st);
      }
      return st;
    }

    function applyDiagnosticsToView(path) {
      if (activePath !== path) return;
      const items = pendingDiags.get(path) || [];
      const cmDiags = toCmDiagnostics(view.state.doc, items);
      view.dispatch(cmSetDiagnostics(view.state, cmDiags));
    }

    return {
      openFile(path, content) {
        if (activePath && states.has(activePath)) {
          states.set(activePath, view.state);
        }
        activePath = path;
        const st = ensureState(path, content);
        if (typeof content === 'string' && st.doc.toString() !== content) {
          const fresh = EditorState.create({ doc: content, extensions: makeExtensions() });
          states.set(path, fresh);
          view.setState(fresh);
        } else {
          view.setState(st);
        }
        applyDiagnosticsToView(path);
        const head = view.state.selection.main.head;
        const line = view.state.doc.lineAt(head);
        if (onCursor) onCursor(line.number, head - line.from + 1);
      },
      setFileContent(path, content) {
        const fresh = EditorState.create({ doc: content, extensions: makeExtensions() });
        states.set(path, fresh);
        if (activePath === path) {
          view.setState(fresh);
          applyDiagnosticsToView(path);
        }
      },
      getValue(path) {
        const target = path || activePath;
        if (target === activePath) return view.state.doc.toString();
        const st = states.get(target);
        return st ? st.doc.toString() : '';
      },
      renameFile(oldPath, newPath) {
        if (states.has(oldPath)) {
          states.set(newPath, states.get(oldPath));
          states.delete(oldPath);
        }
        if (pendingDiags.has(oldPath)) {
          pendingDiags.set(newPath, pendingDiags.get(oldPath));
          pendingDiags.delete(oldPath);
        }
        if (activePath === oldPath) activePath = newPath;
      },
      removeFile(path) {
        states.delete(path);
        pendingDiags.delete(path);
        if (activePath === path) activePath = null;
      },
      setDiagnosticsByFile(mapObj) {
        pendingDiags.clear();
        for (const [p, list] of Object.entries(mapObj || {})) {
          pendingDiags.set(p, list);
        }
        if (activePath) applyDiagnosticsToView(activePath);
      },
      clearDiagnostics() {
        pendingDiags.clear();
        if (activePath) applyDiagnosticsToView(activePath);
      },
      goTo(path, content, lineNum, colNum) {
        this.openFile(path, content);
        const lineIdx = Math.min(Math.max(1, lineNum || 1), view.state.doc.lines);
        const line = view.state.doc.line(lineIdx);
        const pos = Math.min(line.from + Math.max(0, (colNum || 1) - 1), line.to);
        view.dispatch({
          selection: { anchor: pos },
          effects: EditorView.scrollIntoView(pos, { y: 'center' }),
        });
        view.focus();
      },
      focus() {
        view.focus();
      },
      destroy() {
        view.destroy();
      },
    };
  },
};
