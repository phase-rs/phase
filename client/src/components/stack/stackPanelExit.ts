import { createContext } from "react";

/** True while the stack panel is leaving. A context, not a prop: presence
 *  keeps the departing children with the props they last had, and menus
 *  portaled to <body> sit outside the panel's inert subtree. */
export const StackPanelExitingContext = createContext(false);
