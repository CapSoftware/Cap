import {
	BookOpen,
	Hand,
	KeyRound,
	Server,
	ShieldCheck,
	UserRound,
} from "lucide-react";
import Link from "next/link";
import {
	Details,
	Section,
	SectionHead,
	TONES,
} from "@/components/pages/HomeTwo/showcase/layout";

export const Safety = () => (
	<Section tone={TONES.agents} className="!pt-0">
		<SectionHead title="Safe to hand to an agent">
			The limits are built into Cap, not a prompt you have to remember. Read the
			full rules in{" "}
			<Link
				href="/docs/agents/safety"
				className="underline decoration-[rgba(17,17,17,0.3)] underline-offset-[5px] transition-colors duration-200 hover:decoration-[#111111]"
			>
				the agent docs
			</Link>
			.
		</SectionHead>
		<Details
			className="mt-14"
			items={[
				{
					lead: "Reads first.",
					icon: <BookOpen />,
					body: "Reading a Cap never starts transcription, AI or any paid work.",
				},
				{
					lead: "Asks before it acts.",
					icon: <Hand />,
					body: "It shows you the exact change and waits for a yes before it records, uploads, posts or spends.",
				},
				{
					lead: "Secrets stay out of chat.",
					icon: <KeyRound />,
					body: "Passwords, API keys and storage credentials never pass through MCP or the model.",
				},
				{
					lead: "Least privilege.",
					icon: <UserRound />,
					body: "Sign in uses the creator profile. Admin access is asked for, never assumed.",
				},
				{
					lead: "Checked on the server.",
					icon: <ShieldCheck />,
					body: "Installing the skill grants nothing. Every call is checked against your account, and any key can be revoked.",
				},
				{
					lead: "Works headless.",
					icon: <Server />,
					body: "In CI or a container, set CAP_API_KEY. Everything except screen capture works there.",
				},
			]}
		/>
	</Section>
);
