// Pure popup geometry for PresentPopup and its inverse for PopupMoved (PROJECT-PLAN §5.9,
// TASK-2.2.1). Everything is passed in — monitors, work areas, frames — so the module carries no
// `gi://` import and its rules are unit-tested under plain `gjs -m`.
//
// All rectangles are logical; `workAreas[i]` is monitor i's work area (origin top-left).

export function monitorContaining(monitors, x, y) {
    for (let i = 0; i < monitors.length; i++) {
        const m = monitors[i];
        if (x >= m.x && x < m.x + m.width && y >= m.y && y < m.y + m.height)
            return i;
    }
    return -1;
}

function clampAxis(value, min, max) {
    // A frame larger than the work area puts its top-left at the work area's top-left.
    if (max < min)
        return min;
    return Math.min(Math.max(value, min), max);
}

// Exported for the re-clamp after the window maps at its real size (TASK-2.2.1-R3).
export function clampToWorkArea(x, y, width, height, workArea) {
    return {
        x: clampAxis(x, workArea.x, workArea.x + workArea.width - width),
        y: clampAxis(y, workArea.y, workArea.y + workArea.height - height),
    };
}

// Linux windows take resize input just outside their frame, which macOS has none of: the popup
// opens this far past the pointer so it never starts on a resize cursor (C-028).
export const POINTER_OFFSET = 16;

/**
 * The popup's top-left for one request, per §5.9. Rounding happens before the clamp, so a
 * clamped result still sits inside the work area.
 */
export function computePopupPosition({
    mode,
    anchorX = 0,
    anchorY = 0,
    screen = 0,
    relX = 0.5,
    relY = 0.8,
    pointer,
    pointerMonitor,
    monitors,
    workAreas,
    targetFrame = null,
    frameWidth,
    frameHeight,
}) {
    // panel-icon with both anchors 0 is exactly cursor (§5.9).
    if (mode === 'panel-icon' && anchorX === 0 && anchorY === 0)
        mode = 'cursor';

    let monitorIndex = pointerMonitor;
    if (mode === 'panel-icon') {
        const index = monitorContaining(monitors, anchorX, anchorY);
        monitorIndex = index >= 0 ? index : pointerMonitor;
    } else if (mode === 'window' && targetFrame) {
        const centerX = targetFrame.x + targetFrame.width / 2;
        const centerY = targetFrame.y + targetFrame.height / 2;
        const index = monitorContaining(monitors, centerX, centerY);
        monitorIndex = index >= 0 ? index : pointerMonitor;
    } else if (mode === 'center' || mode === 'last-position') {
        // screen 0 = the monitor under the pointer; n ≥ 1 = monitors[n − 1]; absent → 0.
        if (screen >= 1 && screen - 1 < monitors.length)
            monitorIndex = screen - 1;
    }
    const workArea = workAreas[monitorIndex];

    let x;
    let y;
    switch (mode) {
    case 'panel-icon':
        x = anchorX;
        y = anchorY;
        break;
    case 'window':
        if (targetFrame) {
            x = targetFrame.x + (targetFrame.width - frameWidth) / 2;
            y = targetFrame.y + (targetFrame.height - frameHeight) / 2;
        } else {
            x = workArea.x + (workArea.width - frameWidth) / 2;
            y = workArea.y + (workArea.height - frameHeight) / 2;
        }
        break;
    case 'center':
        x = workArea.x + (workArea.width - frameWidth) / 2;
        y = workArea.y + (workArea.height - frameHeight) / 2;
        break;
    case 'last-position':
        // The anchor is the window's top-middle (§4.4 window-position).
        x = workArea.x + relX * workArea.width - frameWidth / 2;
        y = workArea.y + relY * workArea.height;
        break;
    case 'cursor':
    default:
        x = pointer[0] + POINTER_OFFSET;
        y = pointer[1] + POINTER_OFFSET;
        break;
    }

    // The window maps smaller than it finally is (the list and footer allocate after the first
    // commit), so the caller gets the unclamped anchor too and can clamp again at its real size
    // (TASK-2.2.1-R3).
    const baseX = Math.round(x);
    const baseY = Math.round(y);
    const clamped = clampToWorkArea(baseX, baseY, frameWidth, frameHeight, workArea);
    return {...clamped, baseX, baseY, monitorIndex};
}

/**
 * The inverse for PopupMoved: the frame's top-middle as fractions of its monitor's work area,
 * each clamped to 0..1 (§5.9 last-position).
 */
export function relativeAnchor(frame, workArea) {
    return {
        relX: clampAxis((frame.x + frame.width / 2 - workArea.x) / workArea.width, 0, 1),
        relY: clampAxis((frame.y - workArea.y) / workArea.height, 0, 1),
    };
}

/// The list's part of `frame` while the preview widens it: `preWidth` is the frame's width before
/// the slide and `side` the side the pane opened on; without a slide, the frame itself.
export function listFrame(frame, preWidth, side) {
    if (preWidth == null)
        return frame;
    const x = side === 'left' ? frame.x + frame.width - preWidth : frame.x;
    return {x, y: frame.y, width: preWidth, height: frame.height};
}

export function computeSlide(frame, workArea, extraWidth, lastSide = null, preSlideX = null, preSlideWidth = null) {
    // A widening clamped to the work area cannot be undone arithmetically: narrowing restores
    // the stored pre-slide width (TASK-2.3.4-R2).
    const rawWidth = extraWidth < 0 && preSlideWidth != null ? preSlideWidth : frame.width + extraWidth;
    const width = Math.min(Math.max(1, rawWidth), workArea.width);
    let x = frame.x;
    let side = 'right';

    if (extraWidth > 0) {
        if (frame.x + frame.width + extraWidth <= workArea.x + workArea.width) {
            side = 'right';
            x = frame.x;
        } else {
            side = 'left';
            x = Math.max(workArea.x, frame.x - extraWidth);
        }
    } else if (extraWidth < 0) {
        if (preSlideX != null)
            x = preSlideX;
        else if (lastSide === 'left')
            x = frame.x - extraWidth;
        else
            x = frame.x;
        side = lastSide || 'right';
    }

    // Keep the whole frame inside the work area: a restored pre-slide x may no longer fit (TASK-2.3.4-R2).
    const clampedX = Math.max(workArea.x, Math.min(x, workArea.x + workArea.width - width));

    return {x: clampedX, y: frame.y, width, height: frame.height, side};
}

