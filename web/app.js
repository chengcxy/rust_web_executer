(() => {
  'use strict';

  // =========================================================================
  // Built-in Rust Debugging Examples
  // =========================================================================
  const EXAMPLES = [
    {
      id: 'structs-vec',
      name: '结构体与向量调试 (Structs & Vec)',
      defaultBreakpoints: [28],
      defaultWatches: ['total', 'points.len()'],
      code: `#[derive(Debug)]
struct Point {
    x: i32,
    y: i32,
}

impl Point {
    fn distance_sq(&self) -> i32 {
        self.x * self.x + self.y * self.y
    }
}

fn weighted_score(p: &Point, weight: i32) -> i32 {
    let base = p.distance_sq();
    base * weight
}

fn main() {
    let label = String::from("RustScope");
    let points = vec![
        Point { x: 1, y: 2 },
        Point { x: 3, y: 4 },
        Point { x: 5, y: 6 },
    ];

    let mut total = 0;
    for (idx, pt) in points.iter().enumerate() {
        let score = weighted_score(pt, (idx + 1) as i32);
        total += score;
        println!("[{}] #{} {:?} -> score = {}, total = {}", label, idx, pt, score, total);
    }

    println!("Final total = {}", total);
}
`,
    },
    {
      id: 'recursion',
      name: '递归与调用栈 (Fibonacci)',
      defaultBreakpoints: [3],
      defaultWatches: ['n'],
      code: `fn fib(n: u32) -> u64 {
    if n <= 1 {
        return n as u64;
    }
    let left = fib(n - 1);
    let right = fib(n - 2);
    left + right
}

fn main() {
    let target = 6;
    let ans = fib(target);
    println!("fib({}) = {}", target, ans);
}
`,
    },
    {
      id: 'bubble-sort',
      name: '冒泡排序逐步跟踪 (Conditional BP)',
      defaultBreakpoints: [8],
      defaultWatches: ['arr', 'swaps'],
      code: `fn bubble_sort(arr: &mut [i32]) -> usize {
    let n = arr.len();
    let mut swaps = 0;
    for i in 0..n {
        let mut swapped = false;
        for j in 0..(n - 1 - i) {
            if arr[j] > arr[j + 1] {
                arr.swap(j, j + 1);
                swaps += 1;
                swapped = true;
            }
        }
        if !swapped {
            break;
        }
    }
    swaps
}

fn main() {
    let mut nums = [42, 17, 8, 99, 23, 5];
    println!("Before: {:?}", nums);
    let swaps = bubble_sort(&mut nums);
    println!("After : {:?} (swaps = {})", nums, swaps);
}
`,
    },
    {
      id: 'ownership',
      name: '所有权、借用与 HashMap',
      defaultBreakpoints: [7],
      defaultWatches: ['word', 'counts'],
      code: `use std::collections::HashMap;

fn count_words(text: &str) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for raw in text.split_whitespace() {
        let word = raw.to_lowercase();
        let entry = counts.entry(word).or_insert(0);
        *entry += 1;
    }
    counts
}

fn main() {
    let sentence = "Rust makes systems programming safe and Rust makes it fast";
    let counts = count_words(sentence);
    let mut pairs: Vec<(&String, &usize)> = counts.iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));

    for (word, n) in pairs {
        println!("{:<12} : {}", word, n);
    }
}
`,
    },
    {
      id: 'stdin-interactive',
      name: '交互式标准输入 (Stdin)',
      defaultBreakpoints: [15],
      defaultWatches: ['sum'],
      code: `use std::io::{self, Write};

fn main() {
    println!("输入若干整数（每行一个，输入 0 结束）：");
    let mut sum: i64 = 0;
    let mut line = String::new();

    loop {
        print!("num> ");
        io::stdout().flush().unwrap();
        line.clear();
        if io::stdin().read_line(&mut line).unwrap() == 0 {
            break;
        }
        match line.trim().parse::<i64>() {
            Ok(0) => break,
            Ok(v) => {
                sum += v;
                println!("当前累计: {}", sum);
            }
            Err(_) => println!("请输入有效整数！"),
        }
    }

    println!("最终总和 = {}", sum);
}
`,
    },
    {
      id: 'buggy-bsearch',
      name: '排错练习：有 Bug 的二分查找',
      defaultBreakpoints: [7],
      defaultWatches: ['low', 'high', 'mid'],
      code: `fn binary_search(arr: &[i32], target: i32) -> Option<usize> {
    let mut low: usize = 0;
    let mut high: usize = arr.len();

    while low < high {
        let mid = low + (high - low) / 2;
        if arr[mid] == target {
            return Some(mid);
        } else if arr[mid] < target {
            // 试着用单步调试观察：当查找不存在的较大值或边界值时会发生什么？
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    None
}

fn main() {
    let data = [3, 9, 14, 21, 35, 48, 62];
    for &t in &[3, 21, 40, 62] {
        let res = binary_search(&data, t);
        println!("search({:2}) => {:?}", t, res);
    }
}
`,
    },
  ];

  // =========================================================================
  // Application State
  // =========================================================================
  const state = {
    sessionId: null,
    mode: null, // 'run' | 'debug' | null
    status: 'idle', // idle | compiling | running | paused | exited | error
    eventSource: null,
    breakpoints: new Map(), // line -> { line, enabled, condition, hits }
    watches: [],
    diagnostics: [],
    frames: [],
    activeFrame: 0,
    execLine: null, // top frame line in main.rs
    selectedLine: null, // currently inspected frame line in main.rs
    variables: [],
    prevVarValues: new Map(),
    expandedVars: new Set(),
    modalBpLine: null,
  };

  // =========================================================================
  // DOM References
  // =========================================================================
  const $ = (id) => document.getElementById(id);

  const dom = {
    toolchainInfo: $('toolchain-info'),
    exampleSelect: $('example-select'),
    editionSelect: $('edition-select'),
    skipStdToggle: $('skip-std-toggle'),
    btnRun: $('btn-run'),
    btnDebug: $('btn-debug'),
    btnContinue: $('btn-continue'),
    btnPause: $('btn-pause'),
    btnStepOver: $('btn-step-over'),
    btnStepInto: $('btn-step-into'),
    btnStepOut: $('btn-step-out'),
    btnRestart: $('btn-restart'),
    btnStop: $('btn-stop'),
    btnTheme: $('btn-theme'),
    statusBadge: $('status-badge'),
    statusText: $('status-text'),

    codeInput: $('code-input'),
    codeHighlight: $('code-highlight'),
    gutter: $('gutter'),
    lineHighlights: $('line-highlights'),
    cursorPos: $('cursor-pos'),
    returnValBanner: $('return-val-banner'),

    terminalOutput: $('terminal-output'),
    consoleOutput: $('console-output'),
    problemsList: $('problems-list'),
    problemsCount: $('problems-count'),
    stdinForm: $('stdin-form'),
    stdinInput: $('stdin-input'),
    btnSendStdin: $('btn-send-stdin'),
    evalForm: $('eval-form'),
    evalInput: $('eval-input'),
    btnEval: $('btn-eval'),
    btnClearOutput: $('btn-clear-output'),

    variablesBody: $('variables-body'),
    varsCount: $('vars-count'),
    watchForm: $('watch-form'),
    watchInput: $('watch-input'),
    watchList: $('watch-list'),
    watchCount: $('watch-count'),
    stackBody: $('stack-body'),
    stackCount: $('stack-count'),
    breakpointsBody: $('breakpoints-body'),
    bpCount: $('bp-count'),

    bpModal: $('bp-modal'),
    bpModalDesc: $('bp-modal-desc'),
    bpModalForm: $('bp-modal-form'),
    bpConditionInput: $('bp-condition-input'),
    bpModalClose: $('bp-modal-close'),
    bpModalCancel: $('bp-modal-cancel'),

    splitterH: $('splitter-h'),
    splitterV: $('splitter-v'),
    bottomPane: $('bottom-pane'),
    inspectorColumn: $('inspector-column'),
  };

  // =========================================================================
  // Rust Syntax Highlighter (Zero-Dependency Single-Pass Tokenizer)
  // =========================================================================
  const RUST_KEYWORDS = new Set([
    'as', 'async', 'await', 'break', 'const', 'continue', 'crate', 'dyn',
    'else', 'enum', 'extern', 'false', 'fn', 'for', 'if', 'impl', 'in',
    'let', 'loop', 'match', 'mod', 'move', 'mut', 'pub', 'ref', 'return',
    'self', 'Self', 'static', 'struct', 'super', 'trait', 'true', 'type',
    'unsafe', 'use', 'where', 'while',
  ]);

  const RUST_TYPES = new Set([
    'bool', 'char', 'str', 'i8', 'i16', 'i32', 'i64', 'i128', 'isize',
    'u8', 'u16', 'u32', 'u64', 'u128', 'usize', 'f32', 'f64',
    'String', 'Vec', 'Option', 'Result', 'Box', 'Rc', 'Arc', 'HashMap',
    'HashSet', 'BTreeMap', 'BTreeSet', 'Some', 'None', 'Ok', 'Err',
  ]);

  function escapeHtml(str) {
    return str
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;');
  }

  function highlightRust(src) {
    let out = '';
    let i = 0;
    const len = src.length;

    while (i < len) {
      const ch = src[i];
      const next = src[i + 1];

      // Line comment
      if (ch === '/' && next === '/') {
        const end = src.indexOf('\n', i);
        const slice = end === -1 ? src.slice(i) : src.slice(i, end);
        out += `<span class="tok-com">${escapeHtml(slice)}</span>`;
        i += slice.length;
        continue;
      }

      // Block comment
      if (ch === '/' && next === '*') {
        const end = src.indexOf('*/', i + 2);
        const slice = end === -1 ? src.slice(i) : src.slice(i, end + 2);
        out += `<span class="tok-com">${escapeHtml(slice)}</span>`;
        i += slice.length;
        continue;
      }

      // Attribute #[...] or #![...]
      if (ch === '#' && (next === '[' || (next === '!' && src[i + 2] === '['))) {
        let j = i + 1;
        let depth = 0;
        while (j < len) {
          if (src[j] === '[') depth++;
          else if (src[j] === ']') {
            depth--;
            if (depth === 0) {
              j++;
              break;
            }
          }
          j++;
        }
        out += `<span class="tok-attr">${escapeHtml(src.slice(i, j))}</span>`;
        i = j;
        continue;
      }

      // String literal
      if (ch === '"') {
        let j = i + 1;
        while (j < len) {
          if (src[j] === '\\') {
            j += 2;
            continue;
          }
          if (src[j] === '"') {
            j++;
            break;
          }
          j++;
        }
        out += `<span class="tok-str">${escapeHtml(src.slice(i, j))}</span>`;
        i = j;
        continue;
      }

      // Char literal or lifetime 'a
      if (ch === '\'') {
        // Char literal like 'a' or '\n'
        if (src[i + 1] === '\\' && src[i + 3] === '\'') {
          out += `<span class="tok-str">${escapeHtml(src.slice(i, i + 4))}</span>`;
          i += 4;
          continue;
        }
        if (i + 2 < len && src[i + 2] === '\'' && src[i + 1] !== '\n') {
          out += `<span class="tok-str">${escapeHtml(src.slice(i, i + 3))}</span>`;
          i += 3;
          continue;
        }
        // Lifetime
        let j = i + 1;
        while (j < len && /[a-zA-Z0-9_]/.test(src[j])) j++;
        if (j > i + 1) {
          out += `<span class="tok-life">${escapeHtml(src.slice(i, j))}</span>`;
          i = j;
          continue;
        }
      }

      // Numbers
      if (/[0-9]/.test(ch)) {
        let j = i + 1;
        while (j < len && /[0-9a-fA-FxXoObB_.iuf]/.test(src[j])) j++;
        out += `<span class="tok-num">${escapeHtml(src.slice(i, j))}</span>`;
        i = j;
        continue;
      }

      // Identifiers, keywords, types, macros, functions
      if (/[a-zA-Z_]/.test(ch)) {
        let j = i + 1;
        while (j < len && /[a-zA-Z0-9_]/.test(src[j])) j++;
        const word = src.slice(i, j);
        if (src[j] === '!') {
          out += `<span class="tok-mac">${escapeHtml(word)}!</span>`;
          i = j + 1;
          continue;
        }
        if (RUST_KEYWORDS.has(word)) {
          out += `<span class="tok-kw">${word}</span>`;
        } else if (RUST_TYPES.has(word) || /^[A-Z][a-zA-Z0-9_]*$/.test(word)) {
          out += `<span class="tok-ty">${word}</span>`;
        } else if (src[j] === '(') {
          out += `<span class="tok-fn">${word}</span>`;
        } else {
          out += word;
        }
        i = j;
        continue;
      }

      out += escapeHtml(ch);
      i++;
    }

    // Trailing newline keeps height synced with textarea
    if (src.endsWith('\n')) {
      out += '\n';
    }
    return out;
  }

  // =========================================================================
  // Editor Rendering & Synchronization
  // =========================================================================
  function getLineCount() {
    return dom.codeInput.value.split('\n').length;
  }

  function renderEditor() {
    const code = dom.codeInput.value;
    dom.codeHighlight.innerHTML = highlightRust(code);
    renderGutterAndHighlights();
    renderBreakpointsPanel();
  }

  function renderGutterAndHighlights() {
    const count = getLineCount();
    const diagByLine = new Map();
    for (const d of state.diagnostics) {
      if (d.line) {
        const existing = diagByLine.get(d.line);
        if (!existing || d.level === 'error') {
          diagByLine.set(d.line, d.level);
        }
      }
    }

    let gutterHtml = '';
    let hlHtml = '';

    for (let line = 1; line <= count; line++) {
      const bp = state.breakpoints.get(line);
      const diagLevel = diagByLine.get(line);
      const isCurrentExec = state.status === 'paused' && state.selectedLine === line && state.activeFrame === 0;
      const isCallerFrame = state.status === 'paused' && state.selectedLine === line && state.activeFrame > 0;

      const gClasses = ['gutter-line'];
      if (bp) {
        gClasses.push('has-bp');
        if (!bp.enabled) gClasses.push('bp-disabled');
        if (bp.condition) gClasses.push('bp-conditional');
      }
      if (isCurrentExec) gClasses.push('exec-current');
      if (diagLevel === 'error') gClasses.push('diag-error');
      else if (diagLevel === 'warning') gClasses.push('diag-warning');

      const title = bp
        ? bp.condition
          ? `条件断点 (if ${bp.condition}) — 左键移除，右键编辑条件`
          : `断点第 ${line} 行 — 左键移除，右键设置条件`
        : `点击在第 ${line} 行添加断点`;

      gutterHtml += `<div class="${gClasses.join(' ')}" data-line="${line}" title="${escapeHtml(title)}">
        <span class="bp-dot" aria-hidden="true"></span>
        <span>${line}</span>
      </div>`;

      const hClasses = ['hl-row'];
      if (isCurrentExec) hClasses.push('exec-current');
      else if (isCallerFrame) hClasses.push('exec-caller');
      else if (diagLevel === 'error') hClasses.push('diag-error');

      hlHtml += `<div class="${hClasses.join(' ')}"></div>`;
    }

    dom.gutter.innerHTML = gutterHtml;
    dom.lineHighlights.innerHTML = hlHtml;
    syncScroll();
  }

  function syncScroll() {
    const top = dom.codeInput.scrollTop;
    const left = dom.codeInput.scrollLeft;
    dom.codeHighlight.parentElement.scrollTop = top;
    dom.codeHighlight.parentElement.scrollLeft = left;
    dom.gutter.scrollTop = top;
    dom.lineHighlights.style.transform = `translateY(${-top}px)`;
  }

  function scrollToLine(line) {
    if (!line || line < 1) return;
    const lineH = 22;
    const targetY = (line - 1) * lineH;
    const viewH = dom.codeInput.clientHeight;
    if (targetY < dom.codeInput.scrollTop + lineH * 2 || targetY > dom.codeInput.scrollTop + viewH - lineH * 3) {
      dom.codeInput.scrollTop = Math.max(0, targetY - viewH * 0.35);
      syncScroll();
    }
  }

  function updateCursorPos() {
    const pos = dom.codeInput.selectionStart || 0;
    const before = dom.codeInput.value.slice(0, pos);
    const lines = before.split('\n');
    const ln = lines.length;
    const col = lines[lines.length - 1].length + 1;
    dom.cursorPos.textContent = `Ln ${ln}, Col ${col}`;
  }

  // =========================================================================
  // Terminal / Console / Problems Output Helpers
  // =========================================================================
  function appendLog(container, text, cls) {
    const span = document.createElement('span');
    span.className = cls;
    span.textContent = text;
    container.appendChild(span);
    container.scrollTop = container.scrollHeight;
  }

  function clearActiveOutput() {
    const activeTab = document.querySelector('.tab-btn.active')?.dataset.tab;
    if (activeTab === 'terminal') dom.terminalOutput.innerHTML = '';
    else if (activeTab === 'console') dom.consoleOutput.innerHTML = '';
    else if (activeTab === 'problems') {
      state.diagnostics = [];
      renderProblems();
      renderGutterAndHighlights();
    }
  }

  function switchBottomTab(tabName) {
    document.querySelectorAll('.tab-btn').forEach((btn) => {
      const active = btn.dataset.tab === tabName;
      btn.classList.toggle('active', active);
      btn.setAttribute('aria-selected', String(active));
    });
    document.querySelectorAll('.tab-panel').forEach((panel) => {
      panel.classList.toggle('active', panel.id === `panel-${tabName}`);
    });
  }

  function renderProblems() {
    const count = state.diagnostics.length;
    dom.problemsCount.textContent = String(count);
    dom.problemsCount.classList.toggle('hidden', count === 0);

    if (count === 0) {
      dom.problemsList.innerHTML = '<div class="empty-state">暂无编译错误或警告。</div>';
      return;
    }

    dom.problemsList.innerHTML = '';
    for (const d of state.diagnostics) {
      const item = document.createElement('div');
      item.className = 'problem-item';
      const levelClass = d.level === 'error' ? 'error' : 'warning';
      const badgeLabel = d.code ? `${d.level}[${d.code}]` : d.level;
      const locText = d.line ? `main.rs:${d.line}${d.col ? ':' + d.col : ''}` : 'main.rs';

      item.innerHTML = `
        <div class="problem-head">
          <span class="problem-badge ${levelClass}">${escapeHtml(badgeLabel)}</span>
          <span class="problem-msg">${escapeHtml(d.message)}</span>
          <span class="problem-loc">${escapeHtml(locText)}</span>
        </div>
        ${d.rendered ? `<pre class="problem-rendered">${escapeHtml(d.rendered.trim())}</pre>` : ''}
      `;
      if (d.line) {
        item.addEventListener('click', () => {
          scrollToLine(d.line);
          dom.codeInput.focus();
        });
      }
      dom.problemsList.appendChild(item);
    }
  }

  // =========================================================================
  // Inspector Panels (Variables, Watch, Call Stack, Breakpoints)
  // =========================================================================
  function renderVariables(variables) {
    state.variables = variables || [];
    dom.varsCount.textContent = String(state.variables.length);

    if (!state.variables.length) {
      dom.variablesBody.innerHTML =
        state.status === 'paused'
          ? '<div class="empty-state">当前作用域暂无局部变量。</div>'
          : '<div class="empty-state">启动调试并在断点暂停后查看变量。</div>';
      return;
    }

    const ul = document.createElement('ul');
    ul.className = 'var-tree';
    const nextValues = new Map();

    for (const v of state.variables) {
      const prevVal = state.prevVarValues.get(v.name);
      const changed = prevVal !== undefined && prevVal !== v.value;
      nextValues.set(v.name, v.value);
      ul.appendChild(createVarNode(v, changed));
    }

    state.prevVarValues = nextValues;
    dom.variablesBody.innerHTML = '';
    dom.variablesBody.appendChild(ul);
  }

  function createVarNode(v, changed = false) {
    const li = document.createElement('li');
    const row = document.createElement('div');
    row.className = `var-row${changed ? ' var-changed' : ''}`;

    if (v.expandable && v.var_obj) {
      const toggle = document.createElement('button');
      toggle.type = 'button';
      toggle.className = 'var-toggle';
      toggle.textContent = '▸';
      toggle.title = '展开/折叠成员';
      let expanded = false;
      let childrenUl = null;

      toggle.addEventListener('click', async () => {
        if (expanded) {
          expanded = false;
          toggle.textContent = '▸';
          if (childrenUl) childrenUl.remove();
          childrenUl = null;
          return;
        }
        toggle.textContent = '…';
        try {
          const data = await apiPost(`/api/session/${state.sessionId}/var-children`, {
            var_obj: v.var_obj,
          });
          expanded = true;
          toggle.textContent = '▾';
          childrenUl = document.createElement('ul');
          childrenUl.className = 'var-tree';
          if (!data.children || data.children.length === 0) {
            const emptyLi = document.createElement('li');
            emptyLi.className = 'empty-state';
            emptyLi.textContent = '(空)';
            childrenUl.appendChild(emptyLi);
          } else {
            for (const child of data.children) {
              childrenUl.appendChild(createVarNode(child, false));
            }
          }
          li.appendChild(childrenUl);
        } catch (err) {
          toggle.textContent = '▸';
          appendLog(dom.consoleOutput, `展开变量 ${v.name} 失败: ${err.message}\n`, 'log-stderr');
        }
      });
      row.appendChild(toggle);
    } else {
      const spacer = document.createElement('span');
      spacer.className = 'var-spacer';
      row.appendChild(spacer);
    }

    const nameSpan = document.createElement('span');
    nameSpan.className = 'var-name';
    nameSpan.textContent = v.name;
    row.appendChild(nameSpan);

    if (v.is_arg) {
      const argPill = document.createElement('span');
      argPill.className = 'var-arg-pill';
      argPill.textContent = 'arg';
      row.appendChild(argPill);
    }

    if (v.type) {
      const typeSpan = document.createElement('span');
      typeSpan.className = 'var-type';
      typeSpan.textContent = `: ${shortenRustType(v.type)}`;
      typeSpan.title = v.type;
      row.appendChild(typeSpan);
    }

    if (v.value !== undefined && v.value !== '') {
      const eq = document.createElement('span');
      eq.className = 'var-eq';
      eq.textContent = '=';
      row.appendChild(eq);

      const valSpan = document.createElement('span');
      valSpan.className = 'var-val';
      valSpan.textContent = v.value;
      row.appendChild(valSpan);
    }

    li.appendChild(row);
    return li;
  }

  function shortenRustType(ty) {
    return ty
      .replace(/alloc::vec::Vec<([^,>]+),\s*alloc::alloc::Global>/g, 'Vec<$1>')
      .replace(/alloc::string::String/g, 'String')
      .replace(/std::collections::hash::map::HashMap<([^,>]+),\s*([^,>]+),[^>]+>/g, 'HashMap<$1, $2>')
      .replace(/main::/g, '');
  }

  function renderWatches(evaluatedWatches = null) {
    dom.watchCount.textContent = String(state.watches.length);
    if (state.watches.length === 0) {
      dom.watchList.innerHTML = '<div class="empty-state">暂无监视表达式。</div>';
      return;
    }

    const evalMap = new Map();
    if (Array.isArray(evaluatedWatches)) {
      for (const w of evaluatedWatches) {
        evalMap.set(w.expr, w);
      }
    }

    dom.watchList.innerHTML = '';
    state.watches.forEach((expr, idx) => {
      const item = document.createElement('div');
      item.className = 'watch-item';
      const info = evalMap.get(expr);

      let valueHtml = '<span class="watch-val" style="color:var(--text-muted)">(未求值)</span>';
      if (info) {
        if (info.error) {
          valueHtml = `<span class="watch-err" title="${escapeHtml(info.error)}">${escapeHtml(info.error)}</span>`;
        } else {
          valueHtml = `<span class="watch-val">${escapeHtml(info.value ?? '')}</span>`;
        }
      }

      item.innerHTML = `
        <span class="watch-expr">${escapeHtml(expr)}</span>
        <span class="var-eq">=</span>
        ${valueHtml}
        <button type="button" class="mini-remove" title="移除监视" aria-label="移除监视">&times;</button>
      `;

      item.querySelector('.mini-remove').addEventListener('click', () => {
        state.watches.splice(idx, 1);
        syncWatchesToBackend();
      });
      dom.watchList.appendChild(item);
    });
  }

  async function syncWatchesToBackend() {
    renderWatches();
    if (state.sessionId && state.mode === 'debug' && state.status === 'paused') {
      try {
        await apiPost(`/api/session/${state.sessionId}/watches`, {
          watches: state.watches,
        });
      } catch (_) {}
    }
  }

  function renderCallStack(frames, activeFrame) {
    state.frames = frames || [];
    state.activeFrame = activeFrame || 0;
    dom.stackCount.textContent = String(state.frames.length);

    if (!state.frames.length) {
      dom.stackBody.innerHTML = '<div class="empty-state">未暂停。</div>';
      return;
    }

    dom.stackBody.innerHTML = '';
    for (const f of state.frames) {
      const div = document.createElement('div');
      div.className = `frame-item${f.level === state.activeFrame ? ' active' : ''}${f.is_user ? '' : ' frame-external'}`;
      const shortFn = (f.func || '??').replace(/^main::/, '');
      const loc = f.line ? `${basename(f.file)}:${f.line}` : basename(f.file);
      div.innerHTML = `
        <span class="frame-level">#${f.level}</span>
        <span class="frame-func" title="${escapeHtml(f.func || '')}">${escapeHtml(shortFn)}</span>
        <span class="frame-loc">${escapeHtml(loc)}</span>
      `;
      div.addEventListener('click', async () => {
        if (!state.sessionId || state.status !== 'paused') return;
        try {
          await apiPost(`/api/session/${state.sessionId}/frame`, { level: f.level });
        } catch (err) {
          appendLog(dom.consoleOutput, `切换栈帧失败: ${err.message}\n`, 'log-stderr');
        }
      });
      dom.stackBody.appendChild(div);
    }
  }

  function basename(path) {
    if (!path) return '';
    const idx = path.lastIndexOf('/');
    return idx >= 0 ? path.slice(idx + 1) : path;
  }

  function renderBreakpointsPanel() {
    const lines = dom.codeInput.value.split('\n');
    const list = Array.from(state.breakpoints.values()).sort((a, b) => a.line - b.line);
    dom.bpCount.textContent = String(list.length);

    if (!list.length) {
      dom.breakpointsBody.innerHTML = '<div class="empty-state">点击代码行号添加断点。</div>';
      return;
    }

    dom.breakpointsBody.innerHTML = '';
    for (const bp of list) {
      const div = document.createElement('div');
      div.className = 'bp-item';
      const preview = (lines[bp.line - 1] || '').trim();

      div.innerHTML = `
        <input type="checkbox" ${bp.enabled ? 'checked' : ''} aria-label="启用第 ${bp.line} 行断点" />
        <span class="bp-line-link">:${bp.line}</span>
        <span class="bp-preview" title="${escapeHtml(preview)}">${escapeHtml(preview || '(空行)')}</span>
        ${bp.condition ? `<span class="bp-cond-tag" title="条件: ${escapeHtml(bp.condition)}">if ${escapeHtml(bp.condition)}</span>` : ''}
        ${bp.hits ? `<span class="bp-hits-tag" title="命中次数">×${bp.hits}</span>` : ''}
        <button type="button" class="mini-remove" data-act="cond" title="编辑条件">?</button>
        <button type="button" class="mini-remove" data-act="del" title="删除断点">&times;</button>
      `;

      div.querySelector('input').addEventListener('change', (e) => {
        bp.enabled = e.target.checked;
        renderGutterAndHighlights();
        syncBreakpointsToBackend();
      });

      div.querySelector('.bp-line-link').addEventListener('click', () => {
        scrollToLine(bp.line);
      });

      div.querySelector('[data-act="cond"]').addEventListener('click', () => {
        openBpModal(bp.line);
      });

      div.querySelector('[data-act="del"]').addEventListener('click', () => {
        state.breakpoints.delete(bp.line);
        renderGutterAndHighlights();
        renderBreakpointsPanel();
        syncBreakpointsToBackend();
      });

      dom.breakpointsBody.appendChild(div);
    }
  }

  function toggleBreakpoint(line) {
    if (state.breakpoints.has(line)) {
      state.breakpoints.delete(line);
    } else {
      state.breakpoints.set(line, { line, enabled: true, condition: '', hits: 0 });
    }
    renderGutterAndHighlights();
    renderBreakpointsPanel();
    syncBreakpointsToBackend();
  }

  function openBpModal(line) {
    state.modalBpLine = line;
    const existing = state.breakpoints.get(line);
    dom.bpModalDesc.textContent = `仅当条件表达式求值为真时在第 ${line} 行暂停。`;
    dom.bpConditionInput.value = existing?.condition || '';
    dom.bpModal.classList.remove('hidden');
    dom.bpConditionInput.focus();
  }

  function closeBpModal() {
    dom.bpModal.classList.add('hidden');
    state.modalBpLine = null;
  }

  async function syncBreakpointsToBackend() {
    if (!state.sessionId || state.mode !== 'debug' || state.status !== 'paused') {
      return;
    }
    try {
      await apiPost(`/api/session/${state.sessionId}/breakpoints`, {
        breakpoints: serializeBreakpoints(),
      });
    } catch (err) {
      appendLog(dom.consoleOutput, `同步断点失败: ${err.message}\n`, 'log-stderr');
    }
  }

  function serializeBreakpoints() {
    return Array.from(state.breakpoints.values())
      .sort((a, b) => a.line - b.line)
      .map((bp) => ({
        line: bp.line,
        enabled: bp.enabled,
        condition: bp.condition || null,
      }));
  }

  // =========================================================================
  // Session Status & Controls
  // =========================================================================
  function setStatus(newStatus, detailText) {
    state.status = newStatus;
    dom.statusBadge.dataset.state = newStatus;

    const labels = {
      idle: '就绪',
      compiling: '编译中…',
      running: '运行中',
      paused: '已暂停',
      exited: '已结束',
      error: '编译失败',
    };
    dom.statusText.textContent = detailText || labels[newStatus] || newStatus;

    const isBusy = newStatus === 'compiling';
    const isActive = newStatus === 'running' || newStatus === 'paused';
    const isDebugPaused = state.mode === 'debug' && newStatus === 'paused';
    const isDebugRunning = state.mode === 'debug' && newStatus === 'running';

    dom.btnRun.disabled = isBusy;
    dom.btnDebug.disabled = isBusy;

    dom.btnContinue.disabled = !isDebugPaused;
    dom.btnPause.disabled = !isDebugRunning;
    dom.btnStepOver.disabled = !isDebugPaused;
    dom.btnStepInto.disabled = !isDebugPaused;
    dom.btnStepOut.disabled = !isDebugPaused;
    dom.btnRestart.disabled = !(state.mode === 'debug' && (isActive || newStatus === 'exited'));
    dom.btnStop.disabled = !isActive;

    dom.stdinInput.disabled = !isActive;
    dom.btnSendStdin.disabled = !isActive;
    dom.evalInput.disabled = !isDebugPaused;
    dom.btnEval.disabled = !isDebugPaused;

    if (newStatus !== 'paused') {
      state.execLine = null;
      state.selectedLine = null;
      dom.returnValBanner.classList.add('hidden');
      renderGutterAndHighlights();
    }
  }

  // =========================================================================
  // Backend API + Server-Sent Events (SSE)
  // =========================================================================
  async function apiPost(url, body = {}) {
    const res = await fetch(url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify(body),
    });
    const data = await res.json();
    if (!res.ok || data.ok === false) {
      throw new Error(data.error || `HTTP ${res.status}`);
    }
    return data;
  }

  function closeEventStream() {
    if (state.eventSource) {
      state.eventSource.close();
      state.eventSource = null;
    }
  }

  async function stopCurrentSession(silent = false) {
    closeEventStream();
    if (state.sessionId) {
      const sid = state.sessionId;
      state.sessionId = null;
      try {
        await apiPost(`/api/session/${sid}/stop`, {});
      } catch (_) {}
    }
    if (!silent) {
      setStatus('idle');
      renderVariables([]);
      renderCallStack([], 0);
    }
  }

  function connectEvents(sessionId) {
    closeEventStream();
    const es = new EventSource(`/api/session/${sessionId}/events`);
    state.eventSource = es;

    es.addEventListener('compile', (ev) => {
      const data = JSON.parse(ev.data);
      state.diagnostics = data.diagnostics || [];
      renderProblems();
      renderGutterAndHighlights();

      if (data.success) {
        appendLog(
          dom.terminalOutput,
          `✓ 编译成功 (${data.duration_ms} ms)\n`,
          'log-system'
        );
      } else {
        appendLog(
          dom.terminalOutput,
          `✗ 编译失败 (${data.duration_ms} ms)，请查看「编译诊断」面板。\n`,
          'log-stderr'
        );
        switchBottomTab('problems');
      }
    });

    es.addEventListener('output', (ev) => {
      const data = JSON.parse(ev.data);
      if (data.stream === 'console') {
        appendLog(dom.consoleOutput, data.text, 'log-system');
      } else if (data.stream === 'system') {
        appendLog(dom.terminalOutput, data.text, 'log-system');
      } else if (data.stream === 'stderr') {
        appendLog(dom.terminalOutput, data.text, 'log-stderr');
      } else {
        appendLog(dom.terminalOutput, data.text, 'log-stdout');
      }
    });

    es.addEventListener('status', (ev) => {
      const data = JSON.parse(ev.data);
      if (data.state === 'paused') {
        const lineText = data.line ? `暂停于第 ${data.line} 行` : '已暂停';
        setStatus('paused', lineText);
        if (data.return_value) {
          dom.returnValBanner.textContent = `返回值: ${data.return_value}`;
          dom.returnValBanner.classList.remove('hidden');
        } else {
          dom.returnValBanner.classList.add('hidden');
        }
        if (data.signal) {
          appendLog(dom.terminalOutput, `\n[信号中断: ${data.signal}]\n`, 'log-stderr');
        }
      } else if (data.state === 'exited') {
        const code = data.exit_code !== undefined && data.exit_code !== null ? data.exit_code : 0;
        const dur = data.duration_ms !== undefined ? `, ${data.duration_ms} ms` : '';
        appendLog(
          dom.terminalOutput,
          `\n[程序已退出，退出码 ${code}${dur}]\n`,
          code === 0 ? 'log-system' : 'log-stderr'
        );
        setStatus('exited', `已退出 (${code})`);
        renderVariables([]);
        renderCallStack([], 0);
        closeEventStream();
      } else if (data.state === 'running') {
        setStatus('running');
      } else if (data.state === 'error') {
        setStatus('error');
        closeEventStream();
      }
    });

    es.addEventListener('state_snapshot', (ev) => {
      const snap = JSON.parse(ev.data);
      const activeFrame = snap.active_frame || 0;
      const frameObj = snap.frame;
      if (frameObj && frameObj.is_user && frameObj.line) {
        state.selectedLine = frameObj.line;
        if (activeFrame === 0) state.execLine = frameObj.line;
        scrollToLine(frameObj.line);
      } else {
        state.selectedLine = null;
      }

      renderCallStack(snap.frames || [], activeFrame);
      renderVariables(snap.variables || []);
      renderWatches(snap.watches || []);
      updateBreakpointHits(snap.breakpoints || []);
      renderGutterAndHighlights();
      renderBreakpointsPanel();
    });

    es.addEventListener('breakpoint_updated', (ev) => {
      const data = JSON.parse(ev.data);
      updateBreakpointHits(data.breakpoints || []);
      renderBreakpointsPanel();
    });

    es.onerror = () => {
      if (state.status === 'exited' || state.status === 'error' || state.status === 'idle') {
        closeEventStream();
      }
    };
  }

  function updateBreakpointHits(gdbBps) {
    for (const bp of state.breakpoints.values()) {
      bp.hits = 0;
    }
    for (const gb of gdbBps) {
      const local = state.breakpoints.get(gb.line);
      if (local) {
        local.hits = gb.hits || 0;
      }
    }
  }

  async function startRun() {
    await stopCurrentSession(true);
    state.mode = 'run';
    state.diagnostics = [];
    state.prevVarValues.clear();
    dom.terminalOutput.innerHTML = '';
    renderProblems();
    renderVariables([]);
    renderCallStack([], 0);
    switchBottomTab('terminal');
    setStatus('compiling');

    try {
      const data = await apiPost('/api/run', {
        code: dom.codeInput.value,
        edition: dom.editionSelect.value,
      });
      state.sessionId = data.session_id;
      connectEvents(data.session_id);
      if (!data.compiled) {
        state.diagnostics = data.compile?.diagnostics || [];
        renderProblems();
        renderGutterAndHighlights();
        setStatus('error');
        switchBottomTab('problems');
      }
    } catch (err) {
      appendLog(dom.terminalOutput, `启动运行失败: ${err.message}\n`, 'log-stderr');
      setStatus('error', '请求失败');
    }
  }

  async function startDebug() {
    await stopCurrentSession(true);
    state.mode = 'debug';
    state.diagnostics = [];
    state.prevVarValues.clear();
    dom.terminalOutput.innerHTML = '';
    dom.consoleOutput.innerHTML = '';
    renderProblems();
    renderVariables([]);
    renderCallStack([], 0);
    switchBottomTab('terminal');
    setStatus('compiling');

    try {
      const data = await apiPost('/api/debug/start', {
        code: dom.codeInput.value,
        edition: dom.editionSelect.value,
        breakpoints: serializeBreakpoints(),
        watches: state.watches,
        skip_std: dom.skipStdToggle.checked,
      });
      state.sessionId = data.session_id;
      connectEvents(data.session_id);
      if (!data.compiled) {
        state.diagnostics = data.compile?.diagnostics || [];
        renderProblems();
        renderGutterAndHighlights();
        setStatus('error');
        switchBottomTab('problems');
      }
    } catch (err) {
      appendLog(dom.terminalOutput, `启动调试失败: ${err.message}\n`, 'log-stderr');
      setStatus('error', '启动失败');
    }
  }

  async function sendDebugCommand(action) {
    if (!state.sessionId || state.mode !== 'debug') return;
    try {
      await apiPost(`/api/session/${state.sessionId}/command`, { action });
    } catch (err) {
      appendLog(dom.consoleOutput, `命令 ${action} 失败: ${err.message}\n`, 'log-stderr');
    }
  }

  // =========================================================================
  // Examples Loader
  // =========================================================================
  function loadExample(exampleId) {
    const ex = EXAMPLES.find((e) => e.id === exampleId) || EXAMPLES[0];
    stopCurrentSession(false);
    dom.codeInput.value = ex.code;
    state.breakpoints.clear();
    for (const ln of ex.defaultBreakpoints || []) {
      state.breakpoints.set(ln, { line: ln, enabled: true, condition: '', hits: 0 });
    }
    state.watches = [...(ex.defaultWatches || [])];
    state.diagnostics = [];
    dom.terminalOutput.innerHTML = '';
    dom.consoleOutput.innerHTML = '';
    renderEditor();
    renderProblems();
    renderWatches();
    updateCursorPos();
  }

  // =========================================================================
  // Resizable Splitters
  // =========================================================================
  function initSplitters() {
    // Horizontal splitter (editor vs bottom drawer)
    let draggingH = false;
    dom.splitterH.addEventListener('mousedown', (e) => {
      e.preventDefault();
      draggingH = true;
      dom.splitterH.classList.add('dragging');
      document.body.style.cursor = 'row-resize';
    });

    // Vertical splitter (editor column vs right inspector)
    let draggingV = false;
    dom.splitterV.addEventListener('mousedown', (e) => {
      e.preventDefault();
      draggingV = true;
      dom.splitterV.classList.add('dragging');
      document.body.style.cursor = 'col-resize';
    });

    window.addEventListener('mousemove', (e) => {
      if (draggingH) {
        const rect = dom.splitterH.parentElement.getBoundingClientRect();
        const newH = Math.max(120, Math.min(rect.height - 180, rect.bottom - e.clientY));
        dom.bottomPane.style.height = `${newH}px`;
      } else if (draggingV) {
        const newW = Math.max(260, Math.min(window.innerWidth * 0.55, window.innerWidth - e.clientX));
        dom.inspectorColumn.style.width = `${newW}px`;
      }
    });

    window.addEventListener('mouseup', () => {
      if (draggingH || draggingV) {
        draggingH = false;
        draggingV = false;
        dom.splitterH.classList.remove('dragging');
        dom.splitterV.classList.remove('dragging');
        document.body.style.cursor = '';
      }
    });
  }

  // =========================================================================
  // Event Listeners & Initialization
  // =========================================================================
  function init() {
    // Populate examples selector
    for (const ex of EXAMPLES) {
      const opt = document.createElement('option');
      opt.value = ex.id;
      opt.textContent = ex.name;
      dom.exampleSelect.appendChild(opt);
    }

    dom.exampleSelect.addEventListener('change', (e) => {
      loadExample(e.target.value);
    });

    // Fetch backend toolchain info
    fetch('/api/health')
      .then((r) => r.json())
      .then((info) => {
        if (info.rustc) {
          const shortRust = info.rustc.split(' ').slice(0, 2).join(' ');
          dom.toolchainInfo.textContent = shortRust;
          dom.toolchainInfo.title = `${info.rustc}\n${info.gdb || ''}`;
        }
      })
      .catch(() => {});

    // Editor input & scroll sync
    dom.codeInput.addEventListener('input', () => {
      renderEditor();
      updateCursorPos();
    });
    dom.codeInput.addEventListener('scroll', syncScroll);
    dom.codeInput.addEventListener('click', updateCursorPos);
    dom.codeInput.addEventListener('keyup', updateCursorPos);

    // Tab indentation & auto-indent inside textarea
    dom.codeInput.addEventListener('keydown', (e) => {
      if (e.key === 'Tab') {
        e.preventDefault();
        const start = dom.codeInput.selectionStart;
        const end = dom.codeInput.selectionEnd;
        const val = dom.codeInput.value;
        dom.codeInput.value = val.slice(0, start) + '    ' + val.slice(end);
        dom.codeInput.selectionStart = dom.codeInput.selectionEnd = start + 4;
        renderEditor();
        updateCursorPos();
      } else if (e.key === 'Enter' && !e.ctrlKey && !e.metaKey) {
        const start = dom.codeInput.selectionStart;
        const val = dom.codeInput.value;
        const lineStart = val.lastIndexOf('\n', start - 1) + 1;
        const currentLine = val.slice(lineStart, start);
        const indentMatch = currentLine.match(/^\s*/);
        let indent = indentMatch ? indentMatch[0] : '';
        if (currentLine.trimEnd().endsWith('{')) {
          indent += '    ';
        }
        if (indent.length > 0) {
          e.preventDefault();
          const end = dom.codeInput.selectionEnd;
          dom.codeInput.value = val.slice(0, start) + '\n' + indent + val.slice(end);
          dom.codeInput.selectionStart = dom.codeInput.selectionEnd = start + 1 + indent.length;
          renderEditor();
          updateCursorPos();
        }
      }
    });

    // Gutter click (toggle breakpoint) & right-click (condition modal)
    dom.gutter.addEventListener('click', (e) => {
      const row = e.target.closest('.gutter-line');
      if (!row) return;
      const line = parseInt(row.dataset.line, 10);
      if (e.shiftKey) {
        openBpModal(line);
      } else {
        toggleBreakpoint(line);
      }
    });

    dom.gutter.addEventListener('contextmenu', (e) => {
      const row = e.target.closest('.gutter-line');
      if (!row) return;
      e.preventDefault();
      const line = parseInt(row.dataset.line, 10);
      openBpModal(line);
    });

    // Breakpoint condition modal
    dom.bpModalForm.addEventListener('submit', (e) => {
      e.preventDefault();
      if (state.modalBpLine === null) return;
      const line = state.modalBpLine;
      const cond = dom.bpConditionInput.value.trim();
      const existing = state.breakpoints.get(line);
      state.breakpoints.set(line, {
        line,
        enabled: existing ? existing.enabled : true,
        condition: cond,
        hits: existing ? existing.hits : 0,
      });
      closeBpModal();
      renderGutterAndHighlights();
      renderBreakpointsPanel();
      syncBreakpointsToBackend();
    });
    dom.bpModalClose.addEventListener('click', closeBpModal);
    dom.bpModalCancel.addEventListener('click', closeBpModal);
    dom.bpModal.addEventListener('click', (e) => {
      if (e.target === dom.bpModal) closeBpModal();
    });

    // Primary buttons & debug toolbar
    dom.btnRun.addEventListener('click', startRun);
    dom.btnDebug.addEventListener('click', startDebug);
    dom.btnContinue.addEventListener('click', () => sendDebugCommand('continue'));
    dom.btnPause.addEventListener('click', () => sendDebugCommand('pause'));
    dom.btnStepOver.addEventListener('click', () => sendDebugCommand('next'));
    dom.btnStepInto.addEventListener('click', () => sendDebugCommand('step'));
    dom.btnStepOut.addEventListener('click', () => sendDebugCommand('finish'));
    dom.btnRestart.addEventListener('click', startDebug);
    dom.btnStop.addEventListener('click', () => stopCurrentSession(false));

    // Bottom tabs
    document.querySelectorAll('.tab-btn').forEach((btn) => {
      btn.addEventListener('click', () => switchBottomTab(btn.dataset.tab));
    });
    dom.btnClearOutput.addEventListener('click', clearActiveOutput);

    // Interactive stdin
    dom.stdinForm.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (!state.sessionId) return;
      const line = dom.stdinInput.value;
      dom.stdinInput.value = '';
      appendLog(dom.terminalOutput, `› ${line}\n`, 'log-stdin');
      try {
        await apiPost(`/api/session/${state.sessionId}/stdin`, { input: line + '\n' });
      } catch (err) {
        appendLog(dom.terminalOutput, `发送 stdin 失败: ${err.message}\n`, 'log-stderr');
      }
    });

    // Debug Console evaluator
    dom.evalForm.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (!state.sessionId || state.status !== 'paused') return;
      const raw = dom.evalInput.value.trim();
      if (!raw) return;
      dom.evalInput.value = '';

      const isRawGdb = raw.startsWith('/gdb ');
      const expr = isRawGdb ? raw.slice(5).trim() : raw;
      appendLog(dom.consoleOutput, `› ${raw}\n`, 'log-eval-expr');

      try {
        const res = await apiPost(`/api/session/${state.sessionId}/eval`, {
          expr,
          raw_gdb: isRawGdb,
        });
        if (!isRawGdb) {
          appendLog(dom.consoleOutput, `  = ${res.value}\n`, 'log-eval-val');
        }
      } catch (err) {
        appendLog(dom.consoleOutput, `  ✗ ${err.message}\n`, 'log-stderr');
      }
    });

    // Watch form
    dom.watchForm.addEventListener('submit', (e) => {
      e.preventDefault();
      const expr = dom.watchInput.value.trim();
      if (!expr) return;
      dom.watchInput.value = '';
      if (!state.watches.includes(expr)) {
        state.watches.push(expr);
        syncWatchesToBackend();
      }
    });

    // Collapsible inspector sections
    document.querySelectorAll('.section-header[data-collapse]').forEach((btn) => {
      btn.addEventListener('click', () => {
        const sec = $(btn.dataset.collapse);
        const collapsed = sec.classList.toggle('collapsed');
        btn.setAttribute('aria-expanded', String(!collapsed));
      });
    });

    // Theme toggle
    const savedTheme = localStorage.getItem('rustscope-theme') || 'dark';
    document.documentElement.setAttribute('data-theme', savedTheme);
    dom.btnTheme.addEventListener('click', () => {
      const cur = document.documentElement.getAttribute('data-theme');
      const next = cur === 'dark' ? 'light' : 'dark';
      document.documentElement.setAttribute('data-theme', next);
      localStorage.setItem('rustscope-theme', next);
    });

    // Global IDE Keyboard Shortcuts
    window.addEventListener('keydown', (e) => {
      if ((e.ctrlKey || e.metaKey) && e.key === 'Enter') {
        e.preventDefault();
        startRun();
      } else if (e.key === 'F5' && !e.shiftKey) {
        e.preventDefault();
        if (state.mode === 'debug' && state.status === 'paused') {
          sendDebugCommand('continue');
        } else {
          startDebug();
        }
      } else if (e.key === 'F5' && e.shiftKey) {
        e.preventDefault();
        stopCurrentSession(false);
      } else if (e.key === 'F10') {
        e.preventDefault();
        if (state.status === 'paused') sendDebugCommand('next');
      } else if (e.key === 'F11' && !e.shiftKey) {
        e.preventDefault();
        if (state.status === 'paused') sendDebugCommand('step');
      } else if (e.key === 'F11' && e.shiftKey) {
        e.preventDefault();
        if (state.status === 'paused') sendDebugCommand('finish');
      } else if (e.key === 'Escape' && !dom.bpModal.classList.contains('hidden')) {
        closeBpModal();
      }
    });

    initSplitters();
    loadExample(EXAMPLES[0].id);
  }

  init();
})();
