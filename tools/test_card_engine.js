#!/usr/bin/env node
/*
 * tools/test_card_engine.js
 * Automated unit tests for views/card.js (pure MathJax 2.7.9 CardEngine state machine,
 * Card-ID guard, HTML preprocessor, discrete pagination, font clamping,
 * <li> wide-equation explicit layout-box wrapper & reset, atomic single-frame reveal,
 * and monochrome MathJax \bbox normalization).
 */
var fs = require('fs');
var path = require('path');
var vm = require('vm');
var assert = require('assert');
var acorn = require('acorn');

var repoRoot = path.resolve(__dirname, '..');
var cardJsPath = path.join(repoRoot, 'views', 'card.js');
var cardJsCode = fs.readFileSync(cardJsPath, 'utf8');

console.log('=== Running CardEngine Unit Tests (views/card.js) ===');

function createMockEnv(userAgent) {
    var elements = {};
    var ids = [
        'slot-a-front', 'slot-a-back', 'slot-b-front', 'slot-b-back',
        'card-a-front', 'card-a-back', 'card-b-front', 'card-b-back',
        'slot-finished', 'card-note-style', 'card-prefetch-note-style', 'card-font-override', 'card-user-font-override', 'finished-title', 'finished-sub'
    ];
    for (var i = 0; i < ids.length; i++) {
        elements[ids[i]] = {
            id: ids[i],
            className: ids[i].indexOf('slot-') === 0 ? 'slot-viewport offscreen' : 'card kindle',
            innerHTML: '',
            textContent: '',
            scrollTop: 0,
            clientHeight: 1000,
            scrollHeight: 1000,
            clientWidth: 960,
            style: {},
            querySelectorAll: function () { return []; }
        };
    }

    var titles = [];
    var timers = [];
    var nextTimerId = 1;
    var visibilitySnapshots = [];
    var jaxRegistry = {};
    var jaxRemoveLog = [];

    function createMockJax(slotId) {
        var entry = {
            slotId: slotId,
            removed: false,
            Remove: function () {
                this.removed = true;
                jaxRemoveLog.push(slotId);
            }
        };
        if (!jaxRegistry[slotId]) jaxRegistry[slotId] = [];
        jaxRegistry[slotId].push(entry);
        return entry;
    }

    var doc = {
        readyState: 'complete',
        _title: '',
        get title() { return this._title; },
        set title(v) { this._title = v; titles.push(v); },
        getElementById: function (id) { return elements[id] || null; },
        addEventListener: function () {},
        createElement: function (tag) {
            return {
                tagName: String(tag || 'span').toUpperCase(),
                className: '',
                style: {},
                children: [],
                parentNode: null,
                appendChild: function (child) {
                    child.parentNode = this;
                    this.children.push(child);
                    return child;
                }
            };
        },
        getElementsByTagName: function () { return [{ appendChild: function () {} }]; }
    };

    var sandbox = {
        window: {},
        document: doc,
        navigator: { userAgent: userAgent || 'Mozilla/5.0 AppleWebKit/537.6 (KHTML, like Gecko) Kindle' },
        console: console,
        MathJax: {
            isReady: true,
            Hub: {
                Register: {
                    StartupHook: function (_evt, fn) { fn(); }
                },
                Queue: function (task, cb) {
                    if (task && task[2]) {
                        visibilitySnapshots.push(task[2].style.visibility || '');
                        task[2]._mathJaxRendered = true;
                        if (task[2].id) {
                            createMockJax(task[2].id);
                        }
                    }
                    if (typeof cb === 'function') cb();
                },
                getAllJax: function (el) {
                    if (!el || !el.id || !jaxRegistry[el.id]) return [];
                    var active = [];
                    var list = jaxRegistry[el.id];
                    for (var i = 0; i < list.length; i++) {
                        if (!list[i].removed) active.push(list[i]);
                    }
                    return active;
                }
            }
        },
        setTimeout: function (fn, delay) {
            var id = nextTimerId++;
            timers.push({ id: id, fn: fn, delay: delay, cleared: false });
            return id;
        },
        clearTimeout: function (id) {
            for (var t = 0; t < timers.length; t++) {
                if (timers[t].id === id) timers[t].cleared = true;
            }
        }
    };
    sandbox.window = sandbox;
    vm.createContext(sandbox);
    vm.runInContext(cardJsCode, sandbox);

    return {
        sandbox: sandbox,
        engine: sandbox.CardEngine,
        elements: elements,
        titles: titles,
        visibilitySnapshots: visibilitySnapshots,
        jaxRemoveLog: jaxRemoveLog,
        getActiveJaxCount: function (slotId) {
            var list = jaxRegistry[slotId] || [];
            var n = 0;
            for (var i = 0; i < list.length; i++) {
                if (!list[i].removed) n++;
            }
            return n;
        },
        getPendingTimerCount: function () {
            var n = 0;
            for (var i = 0; i < timers.length; i++) {
                if (!timers[i].cleared) n++;
            }
            return n;
        },
        flushTimers: function () {
            var safety = 0;
            while (timers.length > 0 && safety < 20) {
                var batch = timers.splice(0, timers.length);
                for (var b = 0; b < batch.length; b++) {
                    if (!batch[b].cleared) batch[b].fn();
                }
                safety++;
            }
        }
    };
}

var env = createMockEnv();

// Test 1: Pure MathJax 2.7.9 engine and CARD_READY signal
assert.strictEqual(env.engine.getState().mathEngine, 'mathjax', 'Engine must be pure MathJax 2.7.9');
assert.ok(env.titles[0] && env.titles[0].indexOf('KA:CARD_READY:') === 0, 'CARD_READY must fire on init');
console.log('[PASS] Test 1: Pure MathJax 2.7.9 CardEngine initializes and emits CARD_READY.');

// Test 2: HTML preprocessor (scripts, bare \ce, unified color normalization, bilingual media placeholders, anti-tofu)
assert.strictEqual(env.engine.getState().uiLang, 'en', 'Default UI language must be English');
var pp = env.engine._preprocessCardHtml;
assert.strictEqual(pp('<script>alert(1)</script><b>Hi</b>'), '<b>Hi</b>');
assert.strictEqual(pp('Water \\ce{H2O} and \\(\\ce{Ca^2+}\\)'), 'Water \\(\\ce{H2O}\\) and \\(\\ce{Ca^2+}\\)');
assert.ok(pp('<span style="color: red">trap</span>').indexOf('class="eink-red"') !== -1);
assert.ok(pp('<span style="color: #0066cc">blue</span>').indexOf('class="eink-color"') !== -1);
assert.ok(pp('<font color="green">green</font>').indexOf('class="eink-color"') !== -1);
assert.ok(pp('<span style="background-color: yellow">hl</span>').indexOf('class="eink-mark"') !== -1);
assert.strictEqual(pp('<span style="color: #555555">gray</span>').indexOf('eink-color'), -1, 'Neutral gray must not get artificial underline');
assert.ok(pp('Listen [sound:test_01.mp3]').indexOf('[Audio unsupported]') !== -1);
assert.ok(pp('<video src="a.mp4"></video>').indexOf('[Video/Embed unsupported]') !== -1);
assert.ok(pp('Figure: <img src="fig1.png">').indexOf('[Image]') !== -1);
assert.strictEqual(pp('\u2068OK\u2069 \uD83C\uDF89 \u2705 \u274C \u26A0\uFE0F'), 'OK  [OK] [X] [!]');
// Switch to Chinese and verify localized placeholders & finished title
env.engine.setConfig({ lang: 'zh' });
assert.strictEqual(env.engine.getState().uiLang, 'zh');
assert.ok(pp('Listen [sound:test_01.mp3]').indexOf('[\u4e0d\u652f\u6301\u97f3\u9891]') !== -1);
assert.ok(pp('<video src="a.mp4"></video>').indexOf('[\u4e0d\u652f\u6301\u89c6\u9891/\u5d4c\u5165\u5185\u5bb9]') !== -1);
assert.ok(pp('Figure: <img src="fig1.png">').indexOf('[\u56fe\u7247]') !== -1);
assert.strictEqual(pp('\u2068OK\u2069 \uD83C\uDF89 \u2705 \u274C \u26A0\uFE0F'), 'OK  [\u5bf9] [\u9519] [!]');
assert.strictEqual(env.elements['finished-title'].textContent, '\u4eca\u65e5\u590d\u4e60\u5df2\u5b8c\u6210');
env.engine.setConfig({ lang: 'en' });
assert.strictEqual(env.elements['finished-title'].textContent, 'Congratulations!');
assert.strictEqual(pp('Plain Chinese & English card with no math'), 'Plain Chinese & English card with no math');
console.log('[PASS] Test 2: HTML preprocessor handles colors, bilingual placeholders, and anti-tofu sanitization.');

// Test 3: Font size defaults to 42px and clamps strictly within [28, 54]
assert.strictEqual(env.engine.getState().fontSizePx, 42);
env.engine.setConfig({ font_size_px: 10 });
assert.strictEqual(env.engine.getState().fontSizePx, 28);
env.engine.setConfig({ font_size_px: 99 });
assert.strictEqual(env.engine.getState().fontSizePx, 54);
env.engine.setConfig({ font_size_px: 42 });
assert.strictEqual(env.engine.getState().fontSizePx, 42);
env.engine.setConfig({ user_font_css: "@font-face { font-family: 'Kanki User Sans'; src: url('file:///mnt/us/extensions/kanki/user_fonts/Custom.ttf'); }" });
assert.ok(env.elements['card-user-font-override'].textContent.indexOf('Kanki User Sans') !== -1);
console.log('[PASS] Test 3: Font size defaults to 42px, clamps within [28, 54], and applies user_font_css.');

// Test 4: Atomic single-frame reveal + Card-ID verified 4-slot pipeline
env.engine.renderImmediate({
    current: { card_id: 101, question_html: 'Q101 \\(x\\)', answer_html: 'A101 \\(y\\)', css: '.c101{}' },
    next: { card_id: 102, question_html: 'Q102', answer_html: 'A102', css: '.c102{}' }
});
assert.strictEqual(env.visibilitySnapshots[0], 'hidden', 'Front must stay hidden while MathJax typesets to avoid 2-frame ghosting');
assert.strictEqual(env.elements['card-a-front'].style.visibility, 'visible', 'Front must become visible once MathJax finishes');
assert.strictEqual(env.engine.getState().activeCardId, 101);
assert.strictEqual(env.elements['card-a-front'].innerHTML, 'Q101 \\(x\\)');
assert.strictEqual(env.elements['card-note-style'].textContent, '.c101{}');

env.engine.flipToAnswer();
assert.strictEqual(env.engine.getState().isFlipped, true);
assert.strictEqual(env.elements['card-a-back'].innerHTML, 'A101 \\(y\\)');
assert.strictEqual(env.elements['slot-a-back'].className, 'slot-viewport group-a');

env.flushTimers();
assert.strictEqual(env.engine.getState().prefetchedCardId, 102);
assert.strictEqual(env.elements['card-b-front'].innerHTML, 'Q102');

var badSwap = env.engine.swapToPrefetched({ expected_card_id: 999 });
assert.strictEqual(badSwap, false, 'Stale Card-ID swap must be rejected');
assert.strictEqual(env.engine.getState().activeCardId, 101, 'Active card must remain untouched on mismatch');

var okSwap = env.engine.swapToPrefetched({
    expected_card_id: 102,
    prefetch_next: { card_id: 103, question_html: 'Q103', answer_html: 'A103', css: '.c103{}' }
});
assert.strictEqual(okSwap, true);
assert.strictEqual(env.engine.getState().activeGroup, 'B');
assert.strictEqual(env.engine.getState().activeCardId, 102);
assert.strictEqual(env.elements['card-note-style'].textContent, '.c102{}');
assert.strictEqual(env.elements['slot-b-front'].className, 'slot-viewport group-b');
console.log('[PASS] Test 4: Atomic single-frame reveal & Card-ID verified 4-slot pipeline pass.');

// Test 5: Discrete 85% viewport pagination (deterministic page stops, exact clamp)
var vpB = env.elements['slot-b-front'];
vpB.clientHeight = 1000;
vpB.scrollHeight = 2200;
vpB.scrollTop = 0;
var st1 = env.engine.pageScroll(1);
assert.strictEqual(vpB.scrollTop, 850);
assert.strictEqual(st1.page, 2);
assert.strictEqual(st1.total, 3);
var st2 = env.engine.pageScroll(1);
assert.strictEqual(vpB.scrollTop, 1200);
assert.strictEqual(st2.page, 3);
var st3 = env.engine.pageScroll(-1);
assert.strictEqual(vpB.scrollTop, 850);
assert.strictEqual(st3.page, 2);
var st4 = env.engine.pageScroll(-1);
assert.strictEqual(vpB.scrollTop, 0);
assert.strictEqual(st4.page, 1);
console.log('[PASS] Test 5: Discrete 85% viewport pagination clamps and hits deterministic stops.');

// Test 6: Wide-equation <li> container width cap + explicit .eq-scale-wrap box & clean unwrap
var mockCard = { tagName: 'DIV', clientWidth: 960 };
var mockLi = {
    tagName: 'LI',
    parentNode: mockCard,
    children: [],
    insertBefore: function (newNode, refNode) {
        newNode.parentNode = this;
        var idx = this.children.indexOf(refNode);
        if (idx === -1) this.children.push(newNode);
        else this.children.splice(idx, 0, newNode);
    },
    removeChild: function (oldNode) {
        var idx = this.children.indexOf(oldNode);
        if (idx !== -1) this.children.splice(idx, 1);
        oldNode.parentNode = null;
    }
};
var eqInLi = { tagName: 'SPAN', scrollWidth: 850, offsetHeight: 54, style: {}, parentNode: mockLi };
mockLi.children.push(eqInLi);

var liAvail = env.engine._getAvailableContainerWidth(eqInLi, mockCard, 876);
assert.ok(liAvail < 820 && liAvail > 760, 'Expected <li> width cap around ~802px, got ' + liAvail);

env.engine._scaleEquationNode(eqInLi, liAvail);
assert.strictEqual(eqInLi.parentNode.className, 'eq-scale-wrap', 'Wide equation in DOM must be wrapped in explicit .eq-scale-wrap');
assert.strictEqual(eqInLi.style.transformOrigin, '0 0');
assert.ok(parseInt(eqInLi.parentNode.style.width, 10) <= liAvail, 'Wrapper width must fit inside <li>');

// Shrink font so equation fits naturally -> must unwrap .eq-scale-wrap cleanly!
eqInLi.scrollWidth = 650;
env.engine._scaleEquationNode(eqInLi, liAvail);
assert.strictEqual(eqInLi.parentNode, mockLi, 'Unscaled equation must unwrap back into <li>');
assert.strictEqual(eqInLi.style.transform, '');
console.log('[PASS] Test 6: <li> container cap & explicit .eq-scale-wrap prevent bullet wrapping and unwrap cleanly.');

// Test 7: Rapid back-to-back renderImmediate cancels stale back/prefetch timers cleanly
env.engine.renderImmediate({
    current: { card_id: 201, question_html: 'Q201', answer_html: 'A201', css: '' },
    next: { card_id: 202, question_html: 'Q202', answer_html: 'A202', css: '' }
});
env.engine.renderImmediate({
    current: { card_id: 301, question_html: 'Q301', answer_html: 'A301', css: '' },
    next: { card_id: 302, question_html: 'Q302', answer_html: 'A302', css: '' }
});
env.flushTimers();
assert.strictEqual(env.engine.getState().activeCardId, 301);
assert.strictEqual(env.engine.getState().prefetchedCardId, 302);
assert.strictEqual(env.elements['card-a-back'].innerHTML, 'A301', 'Stale card 201 back must not overwrite 301');
console.log('[PASS] Test 7: Rapid renderImmediate cancels stale back/prefetch renders without race corruption.');

// Test 8: Finished screen
env.engine.showFinished('Done today');
assert.strictEqual(env.elements['slot-finished'].className, 'slot-viewport');
assert.strictEqual(env.elements['finished-sub'].textContent, 'Done today');
console.log('[PASS] Test 8: Finished state renders cleanly.');

// Test 9: Monochrome MathJax \bbox & color normalization strictly protects transparent layout struts
var cardCssCode = fs.readFileSync(path.join(repoRoot, 'views', 'card.css'), 'utf8');
var cssNoComments = cardCssCode.replace(/\/\*[\s\S]*?\*\//g, '');
assert.strictEqual(
    /\.MathJax\s+\*/.test(cssNoComments),
    false,
    'card.css must NEVER contain `.MathJax *` wildcard rules that override transparent layout struts!'
);
var phantomNode = { style: { color: 'transparent', borderColor: 'transparent' } };
var rgbaZeroNode = { style: { color: 'rgba(0, 0, 0, 0)' } };
var coloredNode = { style: { color: 'yellow', backgroundColor: 'yellow', borderColor: 'red' } };
var mockMathCard = {
    querySelectorAll: function () { return [phantomNode, rgbaZeroNode, coloredNode]; }
};
env.engine._normalizeMathColors(mockMathCard);
assert.strictEqual(phantomNode.style.color, 'transparent');
assert.strictEqual(phantomNode.style.borderColor, 'transparent');
assert.strictEqual(rgbaZeroNode.style.color, 'rgba(0, 0, 0, 0)');
assert.strictEqual(coloredNode.style.color, '#000000');
assert.strictEqual(coloredNode.style.backgroundColor, '#e6e6e6');
assert.strictEqual(coloredNode.style.borderColor, '#000000');
console.log('[PASS] Test 9: MathJax monochrome normalization protects transparent struts and converts colored \\bbox.');

// Test 10: ES5 Host->WebView JSON escaping for U+2028, U+2029, and </script>
var rawEs5Payload = JSON.stringify({
    current: {
        card_id: 401,
        question_html: 'LineA\u2028LineB\u2029<b></script></b>',
        answer_html: 'Ans\u2028Ok',
        css: '.c401 { content: "\u2029"; }'
    },
    next: null
});
var unsafeHostScript = 'if(window.CardEngine){window.CardEngine.renderImmediate(' + rawEs5Payload + ');}';
assert.throws(function () {
    acorn.parse(unsafeHostScript, { ecmaVersion: 5 });
}, SyntaxError, 'Unescaped U+2028/U+2029 must fail strict ES5 parsing');

var safeEs5Payload = rawEs5Payload
    .replace(/\u2028/g, '\\u2028')
    .replace(/\u2029/g, '\\u2029')
    .replace(/\0/g, '\\u0000')
    .replace(/<\//g, '<\\/');
assert.strictEqual(safeEs5Payload.indexOf('\u2028'), -1);
assert.strictEqual(safeEs5Payload.indexOf('\u2029'), -1);
assert.strictEqual(safeEs5Payload.indexOf('</'), -1);
var safeHostScript = 'if(window.CardEngine){window.CardEngine.renderImmediate(' + safeEs5Payload + ');}';
acorn.parse(safeHostScript, { ecmaVersion: 5 });
vm.runInContext(safeHostScript, env.sandbox);
assert.strictEqual(env.engine.getState().activeCardId, 401);
console.log('[PASS] Test 10: Escaped Host->WebView JSON with U+2028/U+2029 and </script> parses & runs cleanly under strict ES5.');

// Test 11: Single canonical MathJax config in card.html disables FastPreview, AssistiveMML, and menus (no duplicate in card.js)
var cardHtmlCode = fs.readFileSync(path.join(repoRoot, 'views', 'card.html'), 'utf8');
assert.ok(cardHtmlCode.indexOf('showMathMenu: false') !== -1, 'card.html must disable showMathMenu');
assert.ok(cardHtmlCode.indexOf('showMathMenuMSIE: false') !== -1, 'card.html must disable showMathMenuMSIE');
assert.ok(cardHtmlCode.indexOf('FastPreview: false') !== -1, 'card.html must disable FastPreview');
assert.ok(cardHtmlCode.indexOf('assistiveMML: false') !== -1, 'card.html must disable assistiveMML');
assert.ok(cardHtmlCode.indexOf('"fast-preview": { disabled: true }') !== -1, 'card.html must disable fast-preview extension');
assert.ok(cardHtmlCode.indexOf('AssistiveMML: { disabled: true }') !== -1, 'card.html must disable AssistiveMML extension');
assert.ok(cardHtmlCode.indexOf('mathjax/MathJax.js?config=TeX-AMS_HTML') !== -1, 'card.html must keep ?config=TeX-AMS_HTML');
assert.strictEqual(cardJsCode.indexOf('showMathMenu'), -1, 'card.js must not duplicate canonical MathJax.Hub.Config from card.html');
assert.strictEqual(cardJsCode.indexOf('inlineMath'), -1, 'card.js must not duplicate tex2jax config from card.html');
console.log('[PASS] Test 11: Single canonical MathJax config in card.html disables FastPreview, AssistiveMML, and interactive menus.');

// Test 12: jax.Remove() runs before every slot reuse and resetForExit() clears all 4 slots & timers
var jaxEnv = createMockEnv();
jaxEnv.engine.renderImmediate({
    current: { card_id: 501, question_html: '\\(x^2\\)', answer_html: '\\(2x\\)', css: '' },
    next: { card_id: 502, question_html: '\\(y^2\\)', answer_html: '\\(2y\\)', css: '' }
});
jaxEnv.flushTimers();
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-front'), 1);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-back'), 1);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-b-front'), 1);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-b-back'), 1);

// Re-rendering card-a-front must invoke jax.Remove() on the prior ElementJax before replacing innerHTML
var removedBeforeReuse = jaxEnv.jaxRemoveLog.length;
jaxEnv.engine.renderImmediate({
    current: { card_id: 503, question_html: '\\(z^2\\)', answer_html: '\\(2z\\)', css: '' },
    next: null
});
assert.ok(
    jaxEnv.jaxRemoveLog.length > removedBeforeReuse && jaxEnv.jaxRemoveLog.indexOf('card-a-front') !== -1,
    'renderImmediate must call jax.Remove() before reusing card-a-front'
);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-front'), 1, 'exactly one live jax should exist in card-a-front');
assert.ok(jaxEnv.getPendingTimerCount() > 0, 'back-render timer should be pending before resetForExit');

// resetForExit() must cancel pending timers, call jax.Remove() on all 4 slots, and clear innerHTML
jaxEnv.engine.resetForExit();
assert.strictEqual(jaxEnv.getPendingTimerCount(), 0, 'resetForExit must cancel all pending timers');
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-front'), 0);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-back'), 0);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-b-front'), 0);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-b-back'), 0);
assert.strictEqual(jaxEnv.elements['card-a-front'].innerHTML, '');
assert.strictEqual(jaxEnv.elements['card-a-back'].innerHTML, '');
assert.strictEqual(jaxEnv.elements['card-b-front'].innerHTML, '');
assert.strictEqual(jaxEnv.elements['card-b-back'].innerHTML, '');
assert.strictEqual(jaxEnv.engine.getState().activeCardId, 0);
assert.strictEqual(jaxEnv.engine.getState().prefetchedCardId, 0);

// showFinished() must also clear all slots & jax
jaxEnv.engine.renderImmediate({
    current: { card_id: 504, question_html: '\\(a\\)', answer_html: '\\(b\\)', css: '' },
    next: null
});
jaxEnv.flushTimers();
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-front'), 1);
jaxEnv.engine.showFinished('All done');
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-front'), 0);
assert.strictEqual(jaxEnv.getActiveJaxCount('card-a-back'), 0);
assert.strictEqual(jaxEnv.elements['card-a-front'].innerHTML, '');
console.log('[PASS] Test 12: jax.Remove() runs before slot reuse and resetForExit()/showFinished() clear all 4 slots & timers.');

// Test 13: Mid-back-render flipToAnswer waits for atomic back MathJax reveal with 1 FLIP_DONE & no duplicate PAGE_STATE
var asyncEnv = createMockEnv();
var deferredBackCallbacks = [];
var holdNextBack = false;
var origQueue = asyncEnv.sandbox.MathJax.Hub.Queue;
asyncEnv.sandbox.MathJax.Hub.Queue = function (task, cb) {
    if (holdNextBack && task && task[2] && task[2].id === 'card-a-back') {
        deferredBackCallbacks.push(function () {
            origQueue(task, cb);
        });
        return;
    }
    origQueue(task, cb);
};

asyncEnv.titles.length = 0;
asyncEnv.engine.renderImmediate({
    current: { card_id: 601, question_html: '\\(a+b\\)', answer_html: '\\(c+d\\)', css: '' },
    next: null
});
var renderTitles = asyncEnv.titles.slice(0);
assert.strictEqual(
    renderTitles.filter(function (t) { return t.indexOf('KA:RENDER_DONE:') === 0; }).length,
    1,
    'renderImmediate must emit exactly 1 RENDER_DONE'
);
assert.strictEqual(
    renderTitles.filter(function (t) { return t.indexOf('KA:PAGE_STATE:') === 0; }).length,
    0,
    'renderImmediate must NOT emit redundant PAGE_STATE before RENDER_DONE'
);

// Hold back MathJax completion and flip mid-render
holdNextBack = true;
asyncEnv.titles.length = 0;
asyncEnv.engine.flipToAnswer();
assert.strictEqual(deferredBackCallbacks.length, 1, 'back MathJax render should be in flight');
assert.strictEqual(
    asyncEnv.elements['card-a-back'].style.visibility,
    'hidden',
    'back slot must remain visibility:hidden while MathJax is still typesetting'
);
assert.strictEqual(
    asyncEnv.elements['slot-a-back'].className,
    'slot-viewport offscreen group-a',
    'back viewport must not switch onscreen until MathJax finishes'
);
assert.strictEqual(
    asyncEnv.titles.filter(function (t) { return t.indexOf('KA:FLIP_DONE:') === 0; }).length,
    0,
    'FLIP_DONE must NOT fire prematurely before back MathJax finishes'
);

// Complete back MathJax -> atomic reveal + 1 FLIP_DONE + 0 duplicate PAGE_STATE
deferredBackCallbacks.shift()();
assert.strictEqual(asyncEnv.elements['card-a-back'].style.visibility, 'visible');
assert.strictEqual(asyncEnv.elements['slot-a-back'].className, 'slot-viewport group-a');
assert.strictEqual(
    asyncEnv.titles.filter(function (t) { return t.indexOf('KA:FLIP_DONE:') === 0; }).length,
    1,
    'exactly 1 FLIP_DONE must fire upon atomic back reveal'
);
assert.strictEqual(
    asyncEnv.titles.filter(function (t) { return t.indexOf('KA:PAGE_STATE:') === 0; }).length,
    0,
    'no redundant PAGE_STATE should accompany FLIP_DONE'
);
console.log('[PASS] Test 13: Mid-back-render flipToAnswer defers atomic reveal and emits 1 FLIP_DONE with 0 redundant PAGE_STATE.');

// Test 14: CJK Ext B preservation, emoji stripping, useful symbol mapping, single-$ currency, CSS cascade & overflow
var p12Env = createMockEnv();
var pp12 = p12Env.engine._preprocessCardHtml;
// CJK Extension B (U+20000 = \uD840\uDC00) MUST be preserved while astral emoji (\uD83C\uDF89, \uD83D\uDE00, \uD83E\uDD14) are stripped
var cjkExtB = '\uD840\uDC00';
assert.strictEqual(pp12('Rare CJK: ' + cjkExtB + ' \uD83C\uDF89\uD83D\uDE00\uD83E\uDD14 end'), 'Rare CJK: ' + cjkExtB + '  end');
// Useful BMP symbols map cleanly (zero tofu / silent deletion)
assert.strictEqual(pp12('\u2713 \u2717 \u2642 \u2640 \u2605 \u2606'), '[OK] [X] (M) (F) [*] [ ]');
p12Env.engine.setConfig({ lang: 'zh' });
assert.strictEqual(pp12('\u2713 \u2717 \u2642 \u2640 \u2605 \u2606'), '[\u5bf9] [\u9519] (\u96c4) (\u96cc) [*] [ ]');
p12Env.engine.setConfig({ lang: 'en' });
// Single-$ currency text must never be mangled as LaTeX math (while \ce, \(...\), $$...$$ work)
assert.strictEqual(pp12('Price is $5 to $10 and $100 to $200.'), 'Price is $5 to $10 and $100 to $200.');
assert.strictEqual(pp12('Cost $5, formula \\(x^2\\), chem \\ce{H2O}, escaped \\$20'), 'Cost $5, formula \\(x^2\\), chem \\(\\ce{H2O}\\), escaped \\$20');
// Verify MathJax inlineMath removed ["$", "$"] in both card.html and card.js
assert.strictEqual(cardHtmlCode.indexOf('["$", "$"]'), -1, 'card.html must not enable single-$ inlineMath');
assert.strictEqual(cardJsCode.indexOf("['$', '$']"), -1, 'card.js must not enable single-$ inlineMath');
// Verify #card-note-style precedes card.css and card-font-override in card.html
assert.ok(
    cardHtmlCode.indexOf('id="card-note-style"') < cardHtmlCode.indexOf('href="card.css"'),
    '#card-note-style must appear BEFORE card.css so E-Ink contrast & font rules win'
);
assert.ok(
    cardHtmlCode.indexOf('href="card.css"') < cardHtmlCode.indexOf('id="card-font-override"'),
    'card.css must appear BEFORE #card-font-override'
);
// Verify card.css includes responsive containment for table, pre, code, svg
assert.ok(cardCssCode.indexOf('.card.kindle table') !== -1 && cardCssCode.indexOf('table-layout: fixed') !== -1);
assert.ok(cardCssCode.indexOf('.card.kindle pre') !== -1 && cardCssCode.indexOf('white-space: pre-wrap') !== -1);
assert.ok(cardCssCode.indexOf('.card.kindle svg') !== -1 && cardCssCode.indexOf('max-width: 100%') !== -1);
console.log('[PASS] Test 14: CJK Ext B preserved, emojis stripped, symbols mapped, $5-$10 currency safe, CSS cascade & overflow verified.');

// Test 15: Prefetch applies scoped next.css cleanly & setConfig font change refits active + back + prefetched slots
var pfEnv = createMockEnv();
var fitCalls = [];
['card-a-front', 'card-a-back', 'card-b-front', 'card-b-back'].forEach(function (id) {
    pfEnv.elements[id].querySelectorAll = function (sel) {
        if (sel === '.MathJax_Display') fitCalls.push(id);
        return [];
    };
});
pfEnv.engine.renderImmediate({
    current: { card_id: 701, question_html: 'Q701', answer_html: 'A701', css: '.active-cls { padding: 4px; }' },
    next: { card_id: 702, question_html: 'Q702', answer_html: 'A702', css: '.next-cls { padding: 12px; }' }
});
pfEnv.flushTimers();
assert.strictEqual(pfEnv.elements['card-note-style'].textContent, '.active-cls { padding: 4px; }');
assert.ok(
    pfEnv.elements['card-prefetch-note-style'].textContent.indexOf('.group-b .next-cls') !== -1,
    'prefetch must scope next.css to .group-b in #card-prefetch-note-style without clobbering active CSS'
);
fitCalls.length = 0;
pfEnv.engine.setConfig({ font_size_px: 48 });
assert.ok(fitCalls.indexOf('card-a-front') !== -1, 'setConfig must refit active front');
assert.ok(fitCalls.indexOf('card-a-back') !== -1, 'setConfig must refit active back');
assert.ok(fitCalls.indexOf('card-b-front') !== -1, 'setConfig must refit prefetched front');
assert.ok(fitCalls.indexOf('card-b-back') !== -1, 'setConfig must refit prefetched back');
console.log('[PASS] Test 15: Prefetch scopes next.css cleanly and font changes refit front, back, and prefetched slots.');

// Test 16: Synthetic full-card STEM markup fixtures (cloze, \ce + currency, CJK Ext B, table/code, disabled img)
var synthFixturePath = path.join(repoRoot, 'tools', 'fixtures', 'synthetic_stem_cards.json');
var synthFixtureRaw = fs.readFileSync(synthFixturePath, 'utf8');
assert.strictEqual(synthFixtureRaw.indexOf('"note_id"'), -1, 'Fixtures must contain zero personal note_id');
var synthFixture = JSON.parse(synthFixtureRaw);
var markupCases = synthFixture.card_markup_cases || [];
assert.ok(markupCases.length >= 5, 'Expected >= 5 synthetic card_markup_cases');

var fxEnv = createMockEnv();
var renderedById = {};
for (var m = 0; m < markupCases.length; m++) {
    var mc = markupCases[m];
    fxEnv.engine.renderImmediate({
        current: { card_id: 800 + m, question_html: mc.front, answer_html: mc.back, css: '' },
        next: null
    });
    fxEnv.flushTimers();
    fxEnv.engine.flipToAnswer();
    renderedById[mc.id] = {
        front: fxEnv.elements['card-a-front'].innerHTML,
        back: fxEnv.elements['card-a-back'].innerHTML
    };
}
assert.ok(renderedById.card_cloze_latex.front.indexOf('class="cloze"') !== -1);
assert.ok(renderedById.card_cloze_latex.back.indexOf('\\int_a^b') !== -1);
assert.ok(renderedById.card_chem_currency.front.indexOf('\\(\\ce{2H2(g) + O2(g) -> 2H2O(l)}\\)') !== -1);
assert.ok(renderedById.card_chem_currency.front.indexOf('$25.50 to $40.00') !== -1);
assert.ok(renderedById.card_cjk_ext_b_symbols.front.indexOf('\uD840\uDC00') !== -1);
assert.ok(renderedById.card_cjk_ext_b_symbols.front.indexOf('[OK] [X] [*]') !== -1);
assert.strictEqual(renderedById.card_cjk_ext_b_symbols.front.indexOf('\uD83D\uDE80'), -1);
assert.ok(renderedById.card_wide_table_code.front.indexOf('<table>') !== -1);
assert.ok(renderedById.card_wide_table_code.back.indexOf('<pre><code>') !== -1);
assert.ok(renderedById.card_disabled_image.front.indexOf('[Image]') !== -1);
assert.strictEqual(renderedById.card_disabled_image.front.indexOf('<img'), -1);
assert.ok(renderedById.card_disabled_image.back.indexOf('[Image]') !== -1);
assert.strictEqual(renderedById.card_disabled_image.back.indexOf('<img'), -1);

// Verify localized Chinese image placeholder on synthetic disabled-image card
fxEnv.engine.setConfig({ lang: 'zh' });
var imgFixture = markupCases.filter(function (x) { return x.id === 'card_disabled_image'; })[0];
fxEnv.engine.renderImmediate({
    current: { card_id: 899, question_html: imgFixture.front, answer_html: imgFixture.back, css: '' },
    next: null
});
assert.ok(fxEnv.elements['card-a-front'].innerHTML.indexOf('[\u56fe\u7247]') !== -1);
assert.strictEqual(fxEnv.elements['card-a-front'].innerHTML.indexOf('<img'), -1);
console.log('[PASS] Test 16: Synthetic full-card STEM fixtures (cloze, \\ce + $, CJK Ext B, table/code, disabled img) pass.');

// Test 17: Plain non-math cards bypass MathJax queue completely while TeX/mhchem cards invoke MathJax
var fastEnv = createMockEnv();
var queueCalls = 0;
var fastOrigQueue = fastEnv.sandbox.MathJax.Hub.Queue;
fastEnv.sandbox.MathJax.Hub.Queue = function (task, cb) {
    queueCalls++;
    fastOrigQueue(task, cb);
};
fastEnv.engine.renderImmediate({
    current: { card_id: 901, question_html: '<b>Plain vocabulary card</b> ($5-$10)', answer_html: 'No formulas here', css: '' },
    next: null
});
fastEnv.flushTimers();
assert.strictEqual(queueCalls, 0, 'Plain non-math cards must bypass MathJax.Hub.Queue completely');
assert.strictEqual(fastEnv.elements['card-a-front'].style.visibility, 'visible');
assert.strictEqual(fastEnv.elements['card-a-back'].style.visibility, 'visible');

fastEnv.engine.renderImmediate({
    current: { card_id: 902, question_html: 'Reaction \\ce{H2O}', answer_html: '\\[E=mc^2\\]', css: '' },
    next: null
});
fastEnv.flushTimers();
assert.strictEqual(queueCalls, 2, 'TeX/mhchem front and back must both invoke MathJax.Hub.Queue');
console.log('[PASS] Test 17: Plain non-math cards bypass MathJax queue (0 calls) while TeX/mhchem cards invoke MathJax.');

console.log('=== ALL 17 CARD ENGINE UNIT TESTS PASSED ===');
