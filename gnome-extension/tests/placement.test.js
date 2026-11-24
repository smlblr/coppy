import {clampToWorkArea, computePopupPosition, computeSlide, listFrame, monitorContaining, relativeAnchor} from '../coppy@smlblr.github.io/placement.js';

function assert(condition, message) {
    if (!condition)
        throw new Error(message);
}

function assertEq(actual, expected, label) {
    if (actual !== expected)
        throw new Error(`${label}: expected ${JSON.stringify(expected)}, got ${JSON.stringify(actual)}`);
}

function assertPosition(actual, x, y, label) {
    assertEq(actual.x, x, `${label} x`);
    assertEq(actual.y, y, `${label} y`);
}

// One 1920×1080 monitor at 1× with a 25 px top bar.
const single = {
    monitors: [{x: 0, y: 0, width: 1920, height: 1080}],
    workAreas: [{x: 0, y: 25, width: 1920, height: 1055}],
    pointerMonitor: 0,
    frameWidth: 450,
    frameHeight: 600,
};

// 1920×1080 beside 2560×1440 at 2× (logical 1280×720), top bar on both.
const dual2x = {
    monitors: [
        {x: 0, y: 0, width: 1920, height: 1080},
        {x: 1920, y: 0, width: 1280, height: 720},
    ],
    workAreas: [
        {x: 0, y: 25, width: 1920, height: 1055},
        {x: 1920, y: 25, width: 1280, height: 695},
    ],
    pointerMonitor: 0,
    frameWidth: 450,
    frameHeight: 600,
};

// 2560×1440 at 1.25× (logical 2048×1152), top bar.
const single125 = {
    monitors: [{x: 0, y: 0, width: 2048, height: 1152}],
    workAreas: [{x: 0, y: 25, width: 2048, height: 1127}],
    pointerMonitor: 0,
    frameWidth: 450,
    frameHeight: 600,
};

export default [
    {
        name: 'with the pointer on the second monitor, every pointer-monitor fallback follows it',
        fn() {
            const onSecond = {...dual2x, pointerMonitor: 1, pointer: [2500, 300]};
            // Work area 1920,25 1280×695; frame 450×600.
            assertPosition(computePopupPosition({...onSecond, mode: 'center', screen: 0}),
                2335, 73, 'center screen 0');
            assertPosition(computePopupPosition({...onSecond, mode: 'center', screen: 7}),
                2335, 73, 'center screen 7 (absent)');
            assertPosition(computePopupPosition({...onSecond, mode: 'window'}),
                2335, 73, 'window without a target');
            assertPosition(
                computePopupPosition({...onSecond, mode: 'panel-icon', anchorX: 99999, anchorY: 99999}),
                2750, 120, 'panel-icon stray anchor');
            assertPosition(
                computePopupPosition({...onSecond, mode: 'last-position', screen: 0, relX: 0.5, relY: 0}),
                2335, 25, 'last-position screen 0');
            assertPosition(
                computePopupPosition({...onSecond, mode: 'last-position', screen: 1, relX: 0.5, relY: 0}),
                735, 25, 'last-position screen 1');
        },
    },
    {
        name: 'cursor puts the top-left just past the pointer on a single monitor',
        fn() {
            assertPosition(
                computePopupPosition({...single, mode: 'cursor', pointer: [500, 300]}),
                516, 316, 'cursor'
            );
        },
    },
    {
        name: 'cursor clamps into the work area at the bottom-right corner and below the top bar',
        fn() {
            assertPosition(
                computePopupPosition({...single, mode: 'cursor', pointer: [1900, 1000]}),
                1470, 480, 'bottom-right clamp'
            );
            assertPosition(
                computePopupPosition({...single, mode: 'cursor', pointer: [100, 5]}),
                116, 25, 'top-bar clamp'
            );
        },
    },
    {
        name: 'panel-icon anchors the top-left at the anchor and equals cursor when both are 0',
        fn() {
            assertPosition(
                computePopupPosition({...single, mode: 'panel-icon', anchorX: 300, anchorY: 400, pointer: [10, 10]}),
                300, 400, 'panel-icon anchor'
            );
            const asAnchor = computePopupPosition({
                ...single, mode: 'panel-icon', anchorX: 0, anchorY: 0, pointer: [777, 333],
            });
            const asCursor = computePopupPosition({...single, mode: 'cursor', pointer: [777, 333]});
            assertPosition(asAnchor, asCursor.x, asCursor.y, 'anchor (0,0) equals cursor');
        },
    },
    {
        name: 'panel-icon picks the monitor containing the anchor, else the pointer monitor',
        fn() {
            const second = computePopupPosition({
                ...dual2x, mode: 'panel-icon', anchorX: 2500, anchorY: 300, pointer: [10, 10],
            });
            assertPosition(second, 2500, 120, 'anchor on the second monitor clamps to its work area');
            const stray = computePopupPosition({
                ...dual2x, mode: 'panel-icon', anchorX: 9000, anchorY: 9000, pointer: [400, 400],
            });
            assertPosition(stray, 1470, 480, 'stray anchor clamps into the pointer monitor work area');
        },
    },
    {
        name: 'window centres on the target frame, with and without a target',
        fn() {
            const withTarget = computePopupPosition({
                ...single, mode: 'window', pointer: [10, 10],
                targetFrame: {x: 600, y: 200, width: 800, height: 600},
            });
            assertPosition(withTarget, 775, 200, 'centred on the target');

            const withoutTarget = computePopupPosition({...single, mode: 'window', pointer: [10, 10]});
            assertPosition(withoutTarget, 735, 253, 'centred in the pointer monitor work area');
        },
    },
    {
        name: 'window follows the target onto the second monitor',
        fn() {
            const result = computePopupPosition({
                ...dual2x, mode: 'window', pointer: [10, 10],
                targetFrame: {x: 2500, y: 200, width: 400, height: 300},
            });
            assertPosition(result, 2475, 50, 'centred on the second monitor');
        },
    },
    {
        name: 'center selects screen 0, 1, 2 and falls back to the pointer monitor for 7',
        fn() {
            const screen0 = computePopupPosition({...dual2x, mode: 'center', screen: 0, pointer: [10, 10]});
            assertPosition(screen0, 735, 253, 'screen 0 is the pointer monitor');

            const screen1 = computePopupPosition({...dual2x, mode: 'center', screen: 1, pointer: [2500, 300]});
            assertPosition(screen1, 735, 253, 'screen 1 is the first monitor');

            const screen2 = computePopupPosition({...dual2x, mode: 'center', screen: 2, pointer: [10, 10]});
            assertPosition(screen2, 2335, 73, 'screen 2 is the second monitor');

            const screen7 = computePopupPosition({...dual2x, mode: 'center', screen: 7, pointer: [10, 10]});
            assertPosition(screen7, 735, 253, 'absent screen falls back to 0');
        },
    },
    {
        name: 'last-position uses the top-middle anchor of (rel_x, rel_y) on the chosen screen',
        fn() {
            const result = computePopupPosition({
                ...dual2x, mode: 'last-position', screen: 2, relX: 0.5, relY: 0.5, pointer: [10, 10],
            });
            // Second work area 1280 wide, 695 tall: the 600 px frame leaves only 120 px of y range.
            assertPosition(result, 2335, 120, 'top-middle anchor on the second monitor, clamped');

            const screen7 = computePopupPosition({
                ...dual2x, mode: 'last-position', screen: 7, relX: 0.25, relY: 0.1, pointer: [10, 10],
            });
            assertPosition(screen7, 255, 131, 'absent screen falls back to the pointer monitor');
        },
    },
    {
        name: 'last-position default (0.5, 0.8) with an 800 px frame on 1080 clamps upward',
        fn() {
            const result = computePopupPosition({
                ...single, mode: 'last-position', relX: 0.5, relY: 0.8,
                pointer: [10, 10], frameHeight: 800,
            });
            assertPosition(result, 735, 280, 'default anchor clamped to the work-area bottom edge');
        },
    },
    {
        name: 'a pointer 10 px above the bottom edge fits once the window maps at its real height',
        fn() {
            const workArea = {x: 0, y: 25, width: 1920, height: 1055};
            const pointer = [900, workArea.y + workArea.height - 10];
            // The window maps at 380 px; the clamp it earns lets the top sit low (MC-22, 2026-07).
            const placement = computePopupPosition({
                ...single, mode: 'cursor', pointer, frameHeight: 380,
            });
            assert(placement.y + 800 > workArea.y + workArea.height,
                `the small frame did not overflow: y=${placement.y}`);
            const mapped = clampToWorkArea(
                placement.baseX, placement.baseY, 450, 800, workArea);
            assert(mapped.y + 800 <= workArea.y + workArea.height,
                `the mapped frame overflows: y=${mapped.y}`);
            assertEq(mapped.y, workArea.y + workArea.height - 800, 'mapped y');
        },
    },
    {
        name: 'a frame larger than the work area sits at the work area top-left',
        fn() {
            const result = computePopupPosition({
                ...single, mode: 'cursor', pointer: [800, 500], frameWidth: 2500, frameHeight: 1200,
            });
            assertPosition(result, 0, 25, 'oversized frame pinned to the work area');
        },
    },
    {
        name: 'the 2× and 1.25× logical layouts centre correctly',
        fn() {
            const on2x = computePopupPosition({...dual2x, mode: 'center', screen: 2, pointer: [10, 10]});
            assertPosition(on2x, 2335, 73, '2× layout centre');

            const on125 = computePopupPosition({...single125, mode: 'center', screen: 1, pointer: [10, 10]});
            assertPosition(on125, 799, 289, '1.25× layout centre');

            const clamped125 = computePopupPosition({
                ...single125, mode: 'cursor', pointer: [2000, 1100],
            });
            assertPosition(clamped125, 1598, 552, '1.25× bottom-right clamp');
        },
    },
    {
        name: 'monitorContaining finds the right monitor and reports misses as -1',
        fn() {
            assertEq(monitorContaining(dual2x.monitors, 100, 100), 0, 'first monitor');
            assertEq(monitorContaining(dual2x.monitors, 2500, 300), 1, 'second monitor');
            assertEq(monitorContaining(dual2x.monitors, 1920, 0), 1, 'the shared edge belongs to the second');
            assertEq(monitorContaining(dual2x.monitors, 5000, 500), -1, 'outside every monitor');
        },
    },
    {
        name: 'relativeAnchor reports the top-middle as fractions clamped to 0..1',
        fn() {
            const workArea = {x: 0, y: 25, width: 1920, height: 1055};
            const inside = relativeAnchor({x: 700, y: 300, width: 450, height: 400}, workArea);
            assert(Math.abs(inside.relX - (700 + 225) / 1920) < 1e-9, 'relX fraction');
            assert(Math.abs(inside.relY - (300 - 25) / 1055) < 1e-9, 'relY fraction');

            const under = relativeAnchor({x: -500, y: -100, width: 450, height: 400}, workArea);
            assertEq(under.relX, 0, 'left clamp');
            assertEq(under.relY, 0, 'top clamp');

            const beyond = relativeAnchor({x: 2200, y: 1200, width: 450, height: 400}, workArea);
            assertEq(beyond.relX, 1, 'right clamp');
            assertEq(beyond.relY, 1, 'bottom clamp');
        },
    },
    {
        name: 'last-position of relativeAnchor reproduces an unclamped frame within 1 px',
        fn() {
            const workArea = {x: 0, y: 25, width: 1920, height: 1055};
            const frame = {x: 700, y: 300, width: 450, height: 400};
            const rel = relativeAnchor(frame, workArea);
            const back = computePopupPosition({
                mode: 'last-position', relX: rel.relX, relY: rel.relY,
                screen: 1, pointer: [0, 0], pointerMonitor: 0,
                monitors: single.monitors, workAreas: [workArea],
                frameWidth: frame.width, frameHeight: frame.height,
            });
            assert(Math.abs(back.x - frame.x) <= 1, `round-trip x: ${back.x} vs ${frame.x}`);
            assert(Math.abs(back.y - frame.y) <= 1, `round-trip y: ${back.y} vs ${frame.y}`);
        },
    },
    {
        name: 'listFrame: an open preview is left out of the frame last-position stores',
        fn() {
            const workArea = {x: 0, y: 32, width: 1920, height: 1048};
            const right = {x: 300, y: 200, width: 871, height: 600};
            assertEq(JSON.stringify(listFrame(right, 460, 'right')),
                JSON.stringify({x: 300, y: 200, width: 460, height: 600}), 'pane on the right');
            const left = {x: 900, y: 200, width: 871, height: 600};
            assertEq(listFrame(left, 460, 'left').x, 900 + 871 - 460, 'pane on the left');
            assertEq(listFrame(right, null, null), right, 'no preview: the frame itself');
            // The anchor reopens the list where it was, not 205 px off (user report 2026-11-24).
            const rel = relativeAnchor(listFrame(right, 460, 'right'), workArea);
            assert(Math.abs(rel.relX * 1920 - (300 + 230)) < 1e-6, `list centre: ${rel.relX * 1920}`);
        },
    },
    {
        name: 'computeSlide: room on right opens right with x unchanged and width grown',
        fn() {
            const workArea = {x: 0, y: 25, width: 1920, height: 1055};
            const frame = {x: 500, y: 100, width: 450, height: 600};
            const slide = computeSlide(frame, workArea, 411);
            assertEq(slide.side, 'right', 'side');
            assertEq(slide.x, 500, 'x unchanged');
            assertEq(slide.y, 100, 'y unchanged');
            assertEq(slide.width, 861, 'width 450 + 411');
            assertEq(slide.height, 600, 'height unchanged');
        },
    },
    {
        name: 'computeSlide: no room on right opens left with x shifted by extraWidth',
        fn() {
            const workArea = {x: 0, y: 25, width: 1920, height: 1055};
            const frame = {x: 1400, y: 100, width: 450, height: 600};
            const slide = computeSlide(frame, workArea, 411);
            assertEq(slide.side, 'left', 'side');
            assertEq(slide.x, 1400 - 411, 'x shifted left');
            assertEq(slide.width, 861, 'width');
        },
    },
    {
        name: 'computeSlide: no room either side clamps x to workArea.x and width to workArea.width',
        fn() {
            const workArea = {x: 50, y: 25, width: 600, height: 800};
            const frame = {x: 300, y: 100, width: 450, height: 600};
            // 450 + 411 = 861 > 600: cannot fit on either side.
            const slide = computeSlide(frame, workArea, 411);
            assertEq(slide.side, 'left', 'side');
            assertEq(slide.x, 50, 'x clamped to workArea.x');
            assertEq(slide.width, 600, 'width clamped to workArea.width');
        },
    },
    {
        name: 'computeSlide: narrowing restores x after left and keeps x after right',
        fn() {
            const workArea = {x: 0, y: 25, width: 1920, height: 1055};
            // After left:
            const frameLeft = {x: 989, y: 100, width: 861, height: 600};
            const narrowLeft = computeSlide(frameLeft, workArea, -411, 'left');
            assertEq(narrowLeft.x, 1400, 'x restored after left');
            assertEq(narrowLeft.width, 450, 'width after narrow');
            assertEq(narrowLeft.side, 'left', 'side preserved');

            // After right:
            const frameRight = {x: 500, y: 100, width: 861, height: 600};
            const narrowRight = computeSlide(frameRight, workArea, -411, 'right');
            assertEq(narrowRight.x, 500, 'x kept after right');
            assertEq(narrowRight.width, 450, 'width after narrow');
            assertEq(narrowRight.side, 'right', 'side preserved');
        },
    },
    {
        name: 'computeSlide: handles work area with non-zero origin on second monitor',
        fn() {
            const workArea = {x: 1920, y: 30, width: 1280, height: 690};
            const frame = {x: 2700, y: 50, width: 450, height: 500};
            // 2700 + 450 + 411 = 3561 > 1920 + 1280 (3200) -> opens left.
            const slide = computeSlide(frame, workArea, 411);
            assertEq(slide.side, 'left', 'side');
            assertEq(slide.x, 2700 - 411, 'x shifted');
            assertEq(slide.width, 861, 'width');
            assertEq(slide.y, 50, 'y unchanged');
        },
    },
    {
        name: 'computeSlide: clamp-then-narrow restores the original x',
        fn() {
            const workArea = {x: 0, y: 25, width: 1000, height: 800};
            const originalX = 150;
            const frame = {x: originalX, y: 100, width: 450, height: 600};
            // 150 + 450 + 411 = 1011 > 1000 -> slides left: Math.max(0, 150 - 411) = 0.
            const expanded = computeSlide(frame, workArea, 411);
            assertEq(expanded.side, 'left', 'side left');
            assertEq(expanded.x, 0, 'clamped to workArea.x');
            assertEq(expanded.width, 861, 'width 861');

            // Narrowing with preSlideX restores originalX (150) rather than drifting to 0 + 411 = 411.
            const narrowed = computeSlide(expanded, workArea, -411, expanded.side, originalX);
            assertEq(narrowed.x, originalX, 'original x restored via preSlideX');
            assertEq(narrowed.width, 450, 'width restored to 450');
        },
    },
    {
        name: 'computeSlide: widths never below 1 or above the work area',
        fn() {
            const workArea = {x: 0, y: 25, width: 800, height: 600};
            const frame = {x: 100, y: 50, width: 450, height: 500};
            const shrinkTooMuch = computeSlide(frame, workArea, -500);
            assertEq(shrinkTooMuch.width, 1, 'width clamped to 1 minimum');

            const growTooMuch = computeSlide(frame, workArea, 1000);
            assertEq(growTooMuch.width, 800, 'width clamped to workArea.width maximum');
        },
    },
    {
        name: 'computeSlide: right room on a non-zero origin opens right with x unchanged',
        fn() {
            const workArea = {x: 1920, y: 30, width: 1280, height: 690};
            const frame = {x: 1950, y: 50, width: 450, height: 500};
            // 1950 + 450 + 411 = 2811 <= 1920 + 1280 (3200) -> fits on right.
            const slide = computeSlide(frame, workArea, 411);
            assertEq(slide.side, 'right', 'side right');
            assertEq(slide.x, 1950, 'x unchanged');
            assertEq(slide.width, 861, 'width 861');
        },
    },
    {
        name: 'computeSlide: a restored pre-slide x never pushes the frame past the right edge',
        fn() {
            const workArea = {x: 0, y: 25, width: 1920, height: 1055};
            const widened = {x: 0, y: 50, width: 1920, height: 500};
            const restored = computeSlide(widened, workArea, -1600, 'left', 1800);
            assertEq(restored.width, 320, 'width narrowed');
            assertEq(restored.x, 1600, 'x pulled back so the right edge stays at 1920');
        },
    },
    {
        name: 'computeSlide: narrowing after a width-clamped widening restores the pre-slide width',
        fn() {
            const workArea = {x: 0, y: 32, width: 2560, height: 1408};
            const frame = {x: 100, y: 300, width: 450, height: 600};
            const widened = computeSlide(frame, workArea, 2200);
            assertEq(widened.width, 2560, 'widening clamped to the work area');
            const restored = computeSlide(widened, workArea, -2200, widened.side, 100, 450);
            assertEq(restored.width, 450, 'pre-slide width restored');
            assertEq(restored.x, 100, 'pre-slide x restored');
        },
    },
];
