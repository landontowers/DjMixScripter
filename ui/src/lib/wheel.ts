/**
 * Turns wheel events into timeline panning that feels the same on macOS and Linux.
 *
 * Both platforms' WebKit report wheel movement in pixels, but on different scales. WebKitGTK
 * reports a mouse-wheel notch as one 40 px line. macOS reports a slow notch of an ordinary
 * (non-trackpad) wheel as a tenth of a line, 4 px, and only reports more as the wheel spins
 * faster. Trackpads report the finger's travel. Nothing in the event says which device sent it.
 *
 * So the view pans by the reported pixels, 1:1 like a native scroll view, except that a lone
 * notch moves at least one line. A trackpad's events stream in every frame or so and usually
 * carry some movement on the other axis too; those pan 1:1 untouched.
 */

/** One wheel line in pixels: WebKit's scroll step, and a WebKitGTK notch. */
export const LINE_PX = 40;
/** Events this close together are one continuous stream (trackpad frames, a fast spin). */
const STREAM_GAP_MS = 16;
/** Events at least this far apart are separate notches. */
const NOTCH_GAP_MS = 64;

/** A wheel delta in pixels, whatever unit the event used. */
export function wheelDeltaPx(delta: number, deltaMode: number, pagePx: number): number {
  switch (deltaMode) {
    case 1: // DOM_DELTA_LINE
      return delta * LINE_PX;
    case 2: // DOM_DELTA_PAGE
      return delta * pagePx;
    default: // DOM_DELTA_PIXEL
      return delta;
  }
}

export class WheelPanner {
  private lastTimeStamp = Number.NEGATIVE_INFINITY;

  /**
   * Screen pixels to pan for one wheel event.
   * @param alongPx movement along the pan axis, in pixels
   * @param acrossPx movement on the other axis, in pixels (any at all means a trackpad)
   * @param timeStamp the event's `timeStamp`, in ms
   */
  panPx(alongPx: number, acrossPx: number, timeStamp: number): number {
    const gap = timeStamp - this.lastTimeStamp;
    this.lastTimeStamp = timeStamp;
    if (alongPx === 0 || acrossPx !== 0) return alongPx;
    // The minimum fades in from streamed events to separate notches.
    const isolation = Math.min(1, Math.max(0, (gap - STREAM_GAP_MS) / (NOTCH_GAP_MS - STREAM_GAP_MS)));
    return Math.sign(alongPx) * Math.max(Math.abs(alongPx), LINE_PX * isolation);
  }
}
