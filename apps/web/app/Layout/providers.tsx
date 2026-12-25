"use client";

import { SessionProvider as NASessionProvider } from "next-auth/react";
import type { PropsWithChildren } from "react";

export function SessionProvider({ children }: PropsWithChildren) {
	return <NASessionProvider>{children}</NASessionProvider>;
}
