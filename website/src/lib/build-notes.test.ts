import assert from "node:assert/strict";
import { test } from "node:test";

import {
  buildNoteStats,
  copiedUnchanged,
  generatedNotes,
  generatorSite,
  humanNoteShare,
  isGeneratedBuild,
} from "./build-notes";

test("a stat template filled three ways is generated, in any language and behind any prefix", () => {
  assert.deepEqual(
    generatedNotes(["Pick Rate: 97%\nWR: +0%", "vs tanks\nPick Rate: 41%\nWR: -2%", "Pick Rate: 12%\nWR: +5%"]),
    [true, true, true],
  );
  assert.deepEqual(
    generatedNotes(["alım %41, kazanma %52", "alım %12, kazanma %49", "alım %88, kazanma %50", "core"]),
    [true, true, true, false],
  );
  assert.deepEqual(
    generatedNotes([
      "Buy for lane sustain. 31% of spirit builds. Bought @ 4 minutes.",
      "62% of spirit builds. Bought @ 9 minutes.",
      "Buy vs healing. 18% of spirit builds. Bought @ 15 minutes.",
    ]),
    [true, true, true],
  );
});

test("people's notes stay human: copies, orders, counts and a lone stat", () => {
  // A copied build repeats its author's numbers.
  assert.deepEqual(generatedNotes(["+10 spirit for your 2", "+10 spirit for your 2", "+10 spirit for your 2"]), [
    false,
    false,
    false,
  ]);
  // A buy order and a count are not stats.
  assert.deepEqual(generatedNotes(["sell 1", "sell 2", "sell 3", "Piece 1/3", "Piece 2/3", "Piece 3/3"]), [
    false,
    false,
    false,
    false,
    false,
    false,
  ]);
  // Two fillings are not a template yet.
  assert.deepEqual(generatedNotes(["+20% fire rate", "+15% fire rate", "anti heal"]), [false, false, false]);
});

test("the note stats count each item once and leave the generated notes out of the human share", () => {
  const stats = buildNoteStats([
    {
      itemIds: [1, 2, 3, 4],
      notes: {
        1: "Pick Rate: 97% | WR: +0%",
        2: "Pick Rate: 50% | WR: -1%",
        3: "Pick Rate: 9% | WR: +3%",
        4: "my favourite",
      },
    },
    { itemIds: [4, 5], notes: { 4: "still my favourite" } },
  ]);
  assert.deepEqual(stats, { items: 5, humanItems: 1, generated: 3, notes: 5, site: null, copyOf: null });
  assert.equal(humanNoteShare(stats), 0.2);
  assert.equal(isGeneratedBuild(stats), true);
  assert.equal(humanNoteShare(buildNoteStats([])), 0);
  assert.equal(isGeneratedBuild(buildNoteStats([])), false);
});

test("a build crediting a generator site is generated, prose notes and all", () => {
  assert.equal(generatorSite("POCKET AFFLICTION RAIN [52% WR] [deadlocklabs.gg]"), "deadlocklabs.gg");
  assert.equal(generatorSite("Annotated Gun Ivy", "Made with Tracklock.gg"), "tracklock.gg");
  assert.equal(generatorSite("Abrams, low ranks, 52.1% [LockMeta]"), "LockMeta");
  // Hosts and exporters of what a player made are not generators.
  assert.equal(generatorSite("ABL's Spirit Lash [by Lockbuilds]", "ABL TWITCH ABLKZ [exported buildlocker.gg]"), null);
  const stats = buildNoteStats(
    [{ itemIds: [1, 2], notes: { 1: "Seven has zero movement. One more dash saves your life" } }],
    {
      name: "SEVEN STORM [55% WR] [deadlocklabs.gg]",
    },
  );
  assert.deepEqual(stats, { items: 2, humanItems: 0, generated: 1, notes: 1, site: "deadlocklabs.gg", copyOf: null });
  assert.equal(isGeneratedBuild({ ...stats, notes: 0, generated: 0 }), true);
});

test("a barely changed copy of a generated build is generated, a reworked one is its author's", () => {
  const notes = {
    1: "Faster farm. Becomes Cultist",
    2: "One more dash saves your life",
    3: "Burn never drops off",
    4: "Big shield",
  };
  const origin = {
    buildId: 7,
    name: "SEVEN STORM [deadlocklabs.gg]",
    categories: [{ itemIds: [1, 2, 3, 4, 5], notes }],
  };
  // Credit stripped, notes word for word, one item swapped.
  const copy = [{ itemIds: [1, 2, 3, 4, 6], notes }];
  assert.equal(copiedUnchanged(copy, origin.categories), true);
  const stats = buildNoteStats(copy, { name: "my seven" }, origin);
  assert.deepEqual(stats.copyOf, { buildId: 7, site: "deadlocklabs.gg" });
  assert.equal(stats.humanItems, 0);
  assert.equal(isGeneratedBuild(stats), true);
  // Its notes rewritten: the author's.
  const rewritten = [{ itemIds: [1, 2, 3, 4, 6], notes: { 1: "farm first", 2: "dash", 3: notes[3], 4: "shield up" } }];
  assert.equal(buildNoteStats(rewritten, { name: "my seven" }, origin).copyOf, null);
  // Its items reworked: the author's.
  assert.equal(
    copiedUnchanged([{ itemIds: [1, 2, 8, 9, 10, 11], notes: { 1: notes[1], 2: notes[2] } }], origin.categories),
    false,
  );
  // A copy of a person's build stays a person's.
  const human = { ...origin, name: "SEVEN STORM" };
  assert.equal(buildNoteStats(copy, { name: "my seven" }, human).copyOf, null);
  // Without notes it takes a closer item list.
  assert.equal(copiedUnchanged([{ itemIds: [1, 2, 3, 4, 5], notes: {} }], origin.categories), true);
  assert.equal(copiedUnchanged([{ itemIds: [1, 2, 3, 6], notes: {} }], origin.categories), false);
});
