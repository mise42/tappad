import assert from 'node:assert/strict';
import test from 'node:test';

import {
  beginGesture,
  centroid,
  createKeyPress,
  KEY_PRESS_DELAY_MS,
  recordPosition,
  shouldBeginDrag,
  shouldRightClick,
  shouldTap,
  TAP_MAX_TRAVEL,
} from './gestureState.ts';

test('a stationary press up to 400 ms is a tap, including the 220-350 ms range that used to be dropped', () => {
  const tap = beginGesture({ x: 0, y: 0 }, 100);
  recordPosition(tap, { x: 3, y: 4 });
  assert.equal(shouldTap(tap, 100 + 300), true);
  assert.equal(shouldTap(tap, 100 + 399), true);
  assert.equal(shouldTap(tap, 100 + 400), false);
});

test('travel past the tap slop is sticky even when the finger returns to where it started', () => {
  const gesture = beginGesture({ x: 0, y: 0 }, 100);
  recordPosition(gesture, { x: TAP_MAX_TRAVEL, y: 0 });
  recordPosition(gesture, { x: 1, y: 0 });
  assert.equal(gesture.moved, true);
  assert.equal(shouldTap(gesture, 150), false);
});

test('a resting or moving single finger never drags unless the touch follows a tap', () => {
  const plain = beginGesture({ x: 0, y: 0 }, 100);
  recordPosition(plain, { x: 40, y: 0 });
  assert.equal(shouldBeginDrag(plain), false);

  const afterTap = beginGesture({ x: 0, y: 0 }, 100, true);
  assert.equal(shouldBeginDrag(afterTap), true);
  afterTap.maxTouches = 2;
  assert.equal(shouldBeginDrag(afterTap), false);
});

test('a two-finger tap is a right click, a two-finger scroll is not', () => {
  const tap = beginGesture({ x: 0, y: 0 }, 100);
  tap.maxTouches = 2;
  tap.mode = 'scroll';
  tap.anchor = { x: 20, y: 0 };
  recordPosition(tap, { x: 22, y: 3 });
  // The last finger lifts after the other, leaving a single-finger tail.
  tap.mode = 'pointer';
  assert.equal(shouldRightClick(tap, 300), true);
  assert.equal(shouldTap(tap, 300), false);

  const scroll = beginGesture({ x: 0, y: 0 }, 100);
  scroll.maxTouches = 2;
  scroll.mode = 'scroll';
  scroll.anchor = { x: 20, y: 0 };
  recordPosition(scroll, { x: 20, y: 30 });
  assert.equal(shouldRightClick(scroll, 300), false);

  const three = beginGesture({ x: 0, y: 0 }, 100);
  three.maxTouches = 3;
  assert.equal(shouldRightClick(three, 300), false);
});

test('centroid tracks two-finger scrolling without favoring either finger', () => {
  assert.deepEqual(centroid([{ x: 0, y: 10 }, { x: 10, y: 20 }]), { x: 5, y: 15 });
});

function recordKeyPress() {
  const events: string[] = [];
  const press = createKeyPress(() => events.push('down'), () => events.push('up'));
  return { events, press };
}

test('a swipe that starts on a key sends nothing, even when it ends without the page scrolling', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { events, press } = recordKeyPress();
  press.begin({ x: 0, y: 0 });
  press.move({ x: 0, y: TAP_MAX_TRAVEL });
  t.mock.timers.tick(KEY_PRESS_DELAY_MS * 3);
  press.end();
  assert.deepEqual(events, []);
});

test('a quick tap that lifts before the press delay still types the key', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { events, press } = recordKeyPress();
  press.begin({ x: 0, y: 0 });
  press.move({ x: TAP_MAX_TRAVEL - 1, y: 0 });
  t.mock.timers.tick(KEY_PRESS_DELAY_MS - 1);
  press.end();
  assert.deepEqual(events, ['down', 'up']);
  t.mock.timers.tick(KEY_PRESS_DELAY_MS);
  assert.deepEqual(events, ['down', 'up']);
});

test('a held key goes down after the delay and stays down until release', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { events, press } = recordKeyPress();
  press.begin({ x: 0, y: 0 });
  t.mock.timers.tick(KEY_PRESS_DELAY_MS);
  assert.deepEqual(events, ['down']);
  press.move({ x: 40, y: 0 });
  assert.deepEqual(events, ['down']);
  press.end();
  assert.deepEqual(events, ['down', 'up']);
});

test('a touch the scrolling page takes before the delay sends nothing; after it, only the release', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const { events, press } = recordKeyPress();
  press.begin({ x: 0, y: 0 });
  press.cancel();
  t.mock.timers.tick(KEY_PRESS_DELAY_MS * 3);
  assert.deepEqual(events, []);

  press.begin({ x: 0, y: 0 });
  t.mock.timers.tick(KEY_PRESS_DELAY_MS);
  press.cancel();
  assert.deepEqual(events, ['down', 'up']);
});
