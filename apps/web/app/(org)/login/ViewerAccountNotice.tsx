"use client";

import { Button, LogoBadge } from "@cap/ui";
import { signOut } from "next-auth/react";

export function ViewerAccountNotice({ name }: { name: string | null }) {
	return (
		<div className="flex flex-col gap-5 items-center p-7 w-[90vw] max-w-md text-center rounded-xl border bg-gray-3 border-gray-6">
			<LogoBadge className="w-auto h-12" />
			<div className="space-y-2">
				<h1 className="text-xl font-semibold text-gray-12">
					This account can watch and comment
				</h1>
				<p className="text-sm text-gray-10">
					{name ? `You are signed in as ${name}. ` : ""}Only selected accounts
					can create recordings here. Open the link to a recording to watch it
					and leave a comment.
				</p>
			</div>
			<Button
				variant="gray"
				size="sm"
				onClick={() => signOut({ callbackUrl: "/login" })}
			>
				Use another account
			</Button>
		</div>
	);
}
