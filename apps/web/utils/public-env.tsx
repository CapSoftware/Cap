"use client";

import { createContext, type PropsWithChildren, useContext } from "react";

type PublicEnvContext = {
	webUrl: string;
	googleAuthAvailable: boolean;
	emailAuthAvailable: boolean;
	passkeyAuthAvailable: boolean;
	googleOneTapClientId: string | null;
	workosAuthAvailable: boolean;
	oidcAuthAvailable: boolean;
	oidcName: string;
};

const Context = createContext<PublicEnvContext | null>(null);

export function PublicEnvContext(
	props: { value: PublicEnvContext } & PropsWithChildren,
) {
	return (
		<Context.Provider value={props.value}>{props.children}</Context.Provider>
	);
}

export function usePublicEnv() {
	const ctx = useContext(Context);
	if (!ctx)
		throw new Error("usePublicEnv must be used within a PublicEnvContext");
	return ctx;
}
