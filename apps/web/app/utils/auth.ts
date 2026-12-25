import { getCurrentUser } from "@cap/database/auth/session";
import { cache } from "react";

/** Whoever watches the page, including an account that may only comment. */
export const getUser = cache(() => getCurrentUser("viewer"));
