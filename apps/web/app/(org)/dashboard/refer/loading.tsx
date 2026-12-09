// Matches the referral iframe's box (ReferClient) so nothing jumps when it
// arrives.
export default function ReferLoading() {
	return (
		<div
			aria-busy="true"
			className="h-[calc(100dvh-200px)] min-h-[560px] w-full rounded-xl border border-app-line bg-app-surface"
		>
			<output className="sr-only">Loading referrals</output>
		</div>
	);
}
