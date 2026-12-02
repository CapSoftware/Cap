import { MONO } from "@/components/pages/HomeTwo/theme";

export const Tokens = ({ text }: { text: string }) => {
	const parts = text.split(" ");
	const seen = new Map<string, number>();
	return parts.map((token, i) => {
		const n = seen.get(token) ?? 0;
		seen.set(token, n + 1);
		return (
			<span key={`${token}#${n}`}>
				<span className="whitespace-nowrap">{token}</span>
				{i < parts.length - 1 ? " " : ""}
			</span>
		);
	});
};

export const WithCode = ({ text }: { text: string }) =>
	text.split("`").map((part, i) =>
		i % 2 === 1 ? (
			<code
				key={`${i}-${part}`}
				className={`${MONO} whitespace-nowrap rounded-[6px] bg-[#F4F6F9] px-1.5 py-0.5 text-[0.85em] text-[#111111]`}
			>
				{part}
			</code>
		) : (
			part
		),
	);
