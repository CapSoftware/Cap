import type { Metadata } from "next";
import Link from "next/link";
import "./globals.css";

export const metadata: Metadata = {
	title: "Cap Infra with Next.js",
	description: "Upload, process and play videos with Cap Infra",
};

export default function RootLayout({
	children,
}: {
	children: React.ReactNode;
}) {
	return (
		<html lang="en">
			<body>
				<header>
					<Link href="/">Videos</Link>
				</header>
				<main>{children}</main>
			</body>
		</html>
	);
}
