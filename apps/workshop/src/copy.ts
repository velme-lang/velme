import type { AnswerField, PageName } from "./draft.ts";

// Single plain-English copy table for the workshop sign-up page (D-389).
export const copy = Object.freeze({
  pageTitle: "Workshop sign-up",
  appHeading: "Workshop sign-up",
  stepCounter(current: number, total: number): string {
    return `Step ${current} of ${total}`;
  },
  headings: Object.freeze({
    attendance: "Attendance",
    equipment: "Equipment",
    team: "Team",
    review: "Review",
  } satisfies Record<PageName, string>),
  fields: Object.freeze({
    nameLabel: "Your name",
    attendanceLegend: "How will you attend?",
    kitLegend: "Workshop kit",
    groupingLegend: "How will you work?",
    teamLabel: "Team name",
  }),
  choices: Object.freeze({
    attendance: Object.freeze({
      in_person: "In person",
      online: "Online",
    }),
    kit: Object.freeze({
      own: "Bring my own",
      borrow: "Borrow a kit",
    }),
    grouping: Object.freeze({
      solo: "Work solo",
      team: "Join a team",
    }),
  }),
  buttons: Object.freeze({
    continue: "Continue",
    back: "Back",
    startOver: "Start over",
    tryAgain: "Try again",
  }),
  fieldErrors: Object.freeze({
    name: "Enter your name to continue.",
    attendance: "Choose whether you will attend in person or online.",
    kit: "Choose whether you will bring your own kit or borrow one.",
    grouping: "Choose whether you will work solo or join a team.",
    team: "Enter a team name to continue.",
  } satisfies Record<AnswerField, string>),
  tooLongError(max: number): string {
    return `Enter ${max} characters or fewer.`;
  },
  status: Object.freeze({
    pendingStep: "Checking your step…",
    pendingStartOver: "Starting over…",
    stepFailed: "We couldn't change steps. Your answers are still here. Try again.",
    loadFailed: "We couldn't load the workshop form. Nothing was sent or saved.",
    loading: "Loading the workshop form…",
  }),
  review: Object.freeze({
    notice: "Nothing was sent or saved. Your answers stay only on this page.",
    labels: Object.freeze({
      name: "Name",
      attendance: "Attendance",
      kit: "Equipment",
      grouping: "Grouping",
      team: "Team name",
    } satisfies Record<AnswerField, string>),
  }),
});
