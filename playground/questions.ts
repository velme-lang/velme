// The questions after a build (R-WEB-22): what was asked, answered and corrected, as plain data and pure steps. The
// inputs and answers are values of the user's program, so they stay in the page's memory and are untrusted text.
import type { Added, Ran } from "./draft.ts";

/** One question as the Worker finds it (R-RUN-45), each value JSON text. */
export type Question = { inputs: string; answer: string; steps: Ran[]; steps_left_out: number };
/** An answer being corrected: what the program answered, and the text in the form. `step` is its place in the run, or
 * none for the main goal. */
export type Correcting = { step?: number; text: string };
export type Asking = {
  /** The inputs asked about since the draft was opened, which are never asked about again. */
  asked: readonly string[];
  /** Answers the user called right. They wait here so that the verified program stays usable. */
  held: readonly Added[];
  /** The questions still to ask, the one on the page first. */
  left: readonly Question[];
  /** The answer open in a form. */
  open?: Correcting;
  /** The right answer of the question on the page, once the user gave it. */
  main?: Added;
  /** The corrected steps of its run, by place. */
  steps: Readonly<Record<number, Added>>;
};

/** How many questions one draft gets, its corrections included. */
const most = 3;
export const none: Asking = { asked: [], held: [], left: [], steps: {} };
export const wanted = ({ asked }: Asking) => Math.max(0, most - asked.length);

/** Questions about the program as it is now, in place of any that were left. */
export const found = ({ asked, held }: Asking, left: readonly Question[]): Asking =>
  ({ asked, held, left: left.slice(0, most - asked.length), steps: {} });

/** The question on the page is answered, with the example it holds if the answer is right. */
export function answered(asking: Asking, right?: Added): Asking {
  const [question, ...left] = asking.left;
  return question ? { asked: [...asking.asked, question.inputs], held: right ? [...asking.held, right] : asking.held, left,
    steps: {} } : asking;
}

/** Everything the user said, as the examples to add: the answers that were right, then the corrected ones. */
export const examples = ({ held, main, steps }: Asking) => [...held, ...main ? [main] : [], ...Object.values(steps)];
