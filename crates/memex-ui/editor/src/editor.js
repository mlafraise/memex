// The Memex note editor: CodeMirror 6 behind a tiny API used from Rust.
//
//   const ed = create(parent, { doc, onChange, onSave, onOpenLink, readOnly, theme, notes });
//   ed.setDoc(text)  ed.getDoc()  ed.setTheme("dark" | "light")  ed.setNotes([...paths])
//   ed.setReadOnly(bool)  ed.exec("bold" | "italic" | "heading" | "list" | "task" | "link")
//   ed.selectionLines()  ed.applyDoc(text)  ed.setArchived([first, last, ...])
//   ed.focus()  ed.destroy()
//
// Colors come from the CSS variables of the app (see static/app.css), so the
// same theme definition serves the dark and the light theme.

import { Annotation, Compartment, EditorState, StateEffect, StateField } from "@codemirror/state";
import {
  Decoration,
  EditorView,
  MatchDecorator,
  ViewPlugin,
  drawSelection,
  highlightActiveLine,
  keymap,
  placeholder,
} from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { markdown, markdownLanguage } from "@codemirror/lang-markdown";
import { yamlFrontmatter } from "@codemirror/lang-yaml";
import { HighlightStyle, indentOnInput, syntaxHighlighting } from "@codemirror/language";
import { highlightSelectionMatches, search, searchKeymap } from "@codemirror/search";
import {
  autocompletion,
  closeBrackets,
  closeBracketsKeymap,
  completionKeymap,
  startCompletion,
} from "@codemirror/autocomplete";
import { tags as t } from "@lezer/highlight";

const remote = Annotation.define();

const baseTheme = (dark) =>
  EditorView.theme(
    {
      "&": { color: "var(--text)", backgroundColor: "transparent", fontSize: "15px", height: "100%" },
      "&.cm-focused": { outline: "none" },
      ".cm-scroller": { fontFamily: "var(--font)", lineHeight: "1.65", overflow: "auto" },
      ".cm-content": { caretColor: "var(--accent)", padding: "4px 0 40vh", maxWidth: "100%" },
      ".cm-line": { padding: "0 2px" },
      ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--accent)", borderLeftWidth: "2px" },
      "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection":
        { backgroundColor: "var(--selection)" },
      ".cm-activeLine": { backgroundColor: "transparent" },
      ".cm-selectionMatch": { backgroundColor: "var(--accent-soft)" },
      ".cm-searchMatch": { backgroundColor: "var(--warn-soft)", outline: "1px solid var(--warn)" },
      ".cm-searchMatch.cm-searchMatch-selected": { backgroundColor: "var(--accent-soft)" },
      ".cm-panels": { backgroundColor: "var(--card-2)", color: "var(--text)", borderColor: "var(--border)" },
      ".cm-panels.cm-panels-top": { borderBottom: "1px solid var(--border)" },
      ".cm-panels.cm-panels-bottom": { borderTop: "1px solid var(--border)" },
      ".cm-textfield": {
        backgroundColor: "var(--bg)",
        color: "var(--text)",
        border: "1px solid var(--border)",
        borderRadius: "6px",
      },
      ".cm-button": {
        backgroundImage: "none",
        backgroundColor: "var(--card)",
        color: "var(--text)",
        border: "1px solid var(--border)",
        borderRadius: "6px",
      },
      ".cm-tooltip": {
        backgroundColor: "var(--card-2)",
        color: "var(--text)",
        border: "1px solid var(--border)",
        borderRadius: "8px",
        overflow: "hidden",
        boxShadow: "var(--shadow)",
      },
      ".cm-tooltip-autocomplete > ul": { fontFamily: "var(--font)", maxHeight: "16em" },
      ".cm-tooltip-autocomplete > ul > li": { padding: "4px 10px" },
      ".cm-tooltip-autocomplete > ul > li[aria-selected]": { backgroundColor: "var(--accent-soft)", color: "var(--text)" },
      ".cm-completionDetail": { color: "var(--muted)", fontStyle: "normal", marginLeft: "0.8em" },
      ".cm-wikilink": { color: "var(--accent-text)" },
      ".cm-line.cm-archived": { opacity: "0.5", boxShadow: "inset 2px 0 0 var(--border)", backgroundColor: "var(--card-2)" },
      ".cm-placeholder": { color: "var(--faint)" },
    },
    { dark },
  );

const highlight = HighlightStyle.define([
  { tag: t.heading1, fontSize: "1.5em", fontWeight: "700" },
  { tag: t.heading2, fontSize: "1.25em", fontWeight: "650" },
  { tag: [t.heading3, t.heading4, t.heading5, t.heading6], fontWeight: "650" },
  { tag: t.strong, fontWeight: "700" },
  { tag: t.emphasis, fontStyle: "italic" },
  { tag: t.strikethrough, textDecoration: "line-through", color: "var(--muted)" },
  { tag: [t.link, t.url], color: "var(--accent-text)" },
  { tag: t.monospace, fontFamily: "var(--mono)", fontSize: "0.92em", color: "var(--code)" },
  { tag: [t.processingInstruction, t.meta, t.contentSeparator], color: "var(--faint)" },
  { tag: t.quote, color: "var(--muted)", fontStyle: "italic" },
  { tag: [t.list], color: "var(--text)" },
  { tag: [t.keyword, t.atom, t.bool], color: "var(--accent-text)" },
  { tag: [t.propertyName, t.definition(t.propertyName)], color: "var(--muted)" },
  { tag: [t.string], color: "var(--ok)" },
  { tag: [t.number], color: "var(--warn)" },
  { tag: t.comment, color: "var(--faint)" },
]);

const wikiMatcher = new MatchDecorator({
  regexp: /!?\[\[[^\[\]\n]+\]\]/g,
  decoration: Decoration.mark({ class: "cm-wikilink" }),
});

const wikiLinks = ViewPlugin.fromClass(
  class {
    constructor(view) {
      this.decorations = wikiMatcher.createDeco(view);
    }
    update(update) {
      this.decorations = wikiMatcher.updateDeco(update, this.decorations);
    }
  },
  { decorations: (v) => v.decorations },
);

// Archived passages are shown muted. Which lines they are is decided by
// the app (the rules are shared with the server) and given through
// `setArchived`: pairs of line indexes, from 0, both included.
const setArchivedLines = StateEffect.define();
const archivedLine = Decoration.line({ class: "cm-archived" });

function archivedDecorations(doc, pairs) {
  const marks = [];
  for (let i = 0; i + 1 < pairs.length; i += 2) {
    const last = Math.min(pairs[i + 1] + 1, doc.lines);
    for (let n = pairs[i] + 1; n <= last; n++) marks.push(archivedLine.range(doc.line(n).from));
  }
  return Decoration.set(marks, true);
}

const archivedField = StateField.define({
  create: () => Decoration.none,
  update(value, tr) {
    for (const effect of tr.effects) {
      if (effect.is(setArchivedLines)) return archivedDecorations(tr.state.doc, effect.value);
    }
    return tr.docChanged ? value.map(tr.changes) : value;
  },
  provide: (field) => EditorView.decorations.from(field),
});

// Target of the wiki link under `pos`, without alias and heading.
function wikiTargetAt(state, pos) {
  const line = state.doc.lineAt(pos);
  const re = /\[\[([^\[\]\n]+)\]\]/g;
  let m;
  while ((m = re.exec(line.text))) {
    const from = line.from + m.index;
    if (pos >= from && pos <= from + m[0].length) {
      return m[1].split("|")[0].split("#")[0].trim();
    }
  }
  return null;
}

function baseName(path) {
  const name = path.slice(path.lastIndexOf("/") + 1);
  return name.endsWith(".md") ? name.slice(0, -3) : name;
}

export function create(parent, options) {
  const opts = options || {};
  let notes = Array.isArray(opts.notes) ? opts.notes : [];
  const themeConf = new Compartment();
  const readOnlyConf = new Compartment();

  const wikiCompletion = (context) => {
    const before = context.matchBefore(/\[\[[^\[\]|#\n]*/);
    if (!before) return null;
    const counts = new Map();
    for (const p of notes) {
      const b = baseName(p).toLowerCase();
      counts.set(b, (counts.get(b) || 0) + 1);
    }
    const closed = context.state.sliceDoc(context.pos, context.pos + 2) === "]]";
    return {
      from: before.from + 2,
      validFor: /^[^\[\]|#\n]*$/,
      options: notes.map((p) => {
        const name = baseName(p);
        const unique = counts.get(name.toLowerCase()) === 1;
        const full = p.endsWith(".md") ? p.slice(0, -3) : p;
        const dir = p.includes("/") ? p.slice(0, p.lastIndexOf("/")) : "";
        return { label: name, detail: dir, type: "text", apply: (unique ? name : full) + (closed ? "" : "]]") };
      }),
    };
  };

  const view = new EditorView({
    parent,
    state: EditorState.create({
      doc: opts.doc || "",
      extensions: [
        history(),
        drawSelection(),
        indentOnInput(),
        closeBrackets(),
        highlightActiveLine(),
        highlightSelectionMatches(),
        search({ top: true }),
        EditorView.lineWrapping,
        // Notes may start with a YAML front matter block (`---`).
        yamlFrontmatter({ content: markdown({ base: markdownLanguage }) }),
        syntaxHighlighting(highlight),
        wikiLinks,
        archivedField,
        autocompletion({ override: [wikiCompletion], icons: false }),
        placeholder(opts.placeholder || ""),
        keymap.of([
          {
            key: "Mod-s",
            preventDefault: true,
            run: () => {
              if (opts.onSave) opts.onSave();
              return true;
            },
          },
          ...closeBracketsKeymap,
          ...defaultKeymap,
          ...historyKeymap,
          ...searchKeymap,
          ...completionKeymap,
          indentWithTab,
        ]),
        EditorView.updateListener.of((update) => {
          if (!update.docChanged) return;
          if (update.transactions.some((tr) => tr.annotation(remote))) return;
          if (opts.onChange) opts.onChange();
        }),
        EditorView.domEventHandlers({
          mousedown(event, v) {
            if (!(event.ctrlKey || event.metaKey) || event.button !== 0) return false;
            const pos = v.posAtCoords({ x: event.clientX, y: event.clientY });
            if (pos == null) return false;
            const target = wikiTargetAt(v.state, pos);
            if (!target) return false;
            event.preventDefault();
            if (opts.onOpenLink) opts.onOpenLink(target);
            return true;
          },
        }),
        EditorView.contentAttributes.of({ "aria-label": opts.label || "Note", spellcheck: "true" }),
        themeConf.of(baseTheme(opts.theme !== "light")),
        readOnlyConf.of([EditorState.readOnly.of(!!opts.readOnly), EditorView.editable.of(!opts.readOnly)]),
      ],
    }),
  });

  return {
    getDoc: () => view.state.doc.toString(),
    // Replaces the content with a minimal change, so the cursor and the
    // scroll position stay where they were as far as possible.
    setDoc(text) {
      const old = view.state.doc.toString();
      if (old === text) return;
      let start = 0;
      const max = Math.min(old.length, text.length);
      while (start < max && old.charCodeAt(start) === text.charCodeAt(start)) start++;
      let endOld = old.length;
      let endNew = text.length;
      while (endOld > start && endNew > start && old.charCodeAt(endOld - 1) === text.charCodeAt(endNew - 1)) {
        endOld--;
        endNew--;
      }
      view.dispatch({
        changes: { from: start, to: endOld, insert: text.slice(start, endNew) },
        annotations: remote.of(true),
      });
    },
    // Like `setDoc`, but as an edit of the user: it is reported through
    // `onChange` and can be undone.
    applyDoc(text) {
      const old = view.state.doc.toString();
      if (old === text) return;
      let start = 0;
      const max = Math.min(old.length, text.length);
      while (start < max && old.charCodeAt(start) === text.charCodeAt(start)) start++;
      let endOld = old.length;
      let endNew = text.length;
      while (endOld > start && endNew > start && old.charCodeAt(endOld - 1) === text.charCodeAt(endNew - 1)) {
        endOld--;
        endNew--;
      }
      view.dispatch({ changes: { from: start, to: endOld, insert: text.slice(start, endNew) }, userEvent: "input" });
      view.focus();
    },
    // First and last line of the selection, from 0. A selection that ends
    // at the start of a line does not take that line.
    selectionLines() {
      const { doc, selection } = view.state;
      const range = selection.main;
      const first = doc.lineAt(range.from);
      let last = doc.lineAt(range.to);
      if (!range.empty && last.from === range.to && last.number > first.number) last = doc.line(last.number - 1);
      return [first.number - 1, last.number - 1];
    },
    setArchived(pairs) {
      view.dispatch({ effects: setArchivedLines.of(Array.from(pairs || [])) });
    },
    setTheme(name) {
      view.dispatch({ effects: themeConf.reconfigure(baseTheme(name !== "light")) });
    },
    setReadOnly(readOnly) {
      view.dispatch({
        effects: readOnlyConf.reconfigure([EditorState.readOnly.of(!!readOnly), EditorView.editable.of(!readOnly)]),
      });
    },
    setNotes(list) {
      notes = Array.isArray(list) ? list : [];
    },
    // Formatting commands for the toolbar shown above the on-screen keyboard.
    exec(command) {
      const { state } = view;
      const range = state.selection.main;
      const line = state.doc.lineAt(range.from);
      const prefix = (mark, strip) => {
        const m = strip.exec(line.text);
        const has = line.text.startsWith(mark);
        const cut = has ? mark.length : m ? m[0].length : 0;
        const insert = has ? "" : mark;
        view.dispatch({
          changes: { from: line.from, to: line.from + cut, insert },
          selection: { anchor: Math.max(line.from, range.head + insert.length - cut) },
        });
      };
      const wrap = (mark) => {
        const text = state.sliceDoc(range.from, range.to);
        const around = state.sliceDoc(range.from - mark.length, range.to + mark.length);
        if (around === mark + text + mark && text.length > 0) {
          // Already wrapped: unwrap.
          view.dispatch({
            changes: { from: range.from - mark.length, to: range.to + mark.length, insert: text },
            selection: { anchor: range.from - mark.length, head: range.to - mark.length },
          });
          return;
        }
        view.dispatch({
          changes: { from: range.from, to: range.to, insert: mark + text + mark },
          selection: { anchor: range.from + mark.length, head: range.to + mark.length },
        });
      };
      const listMark = /^(\s*)([-*+] (\[[ xX]\] )?|\d+\. )/;
      switch (command) {
        case "heading":
          prefix("## ", /^#{1,6} /);
          break;
        case "bold":
          wrap("**");
          break;
        case "italic":
          wrap("*");
          break;
        case "list":
          prefix("- ", listMark);
          break;
        case "task":
          prefix("- [ ] ", listMark);
          break;
        case "link":
          view.dispatch({ changes: { from: range.from, to: range.to, insert: "[[" }, selection: { anchor: range.from + 2 } });
          startCompletion(view);
          break;
        default:
          return;
      }
      view.focus();
    },
    focus: () => view.focus(),
    destroy: () => view.destroy(),
  };
}
