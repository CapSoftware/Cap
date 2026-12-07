"use client";

interface ReferClientProps {
	token: string;
}

export default function ReferClient({ token }: ReferClientProps) {
	return (
		<iframe
			title="Cap referral program"
			src={`https://app.dub.co/embed/referrals?token=${token}`}
			allow="clipboard-write"
			className="h-[calc(100dvh-200px)] min-h-[560px] w-full rounded-xl border border-app-line bg-app-surface"
		/>
	);
}
