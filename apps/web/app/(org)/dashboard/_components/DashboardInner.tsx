"use client";
import "../dashboard-glass.css";

import { LibraryDoodleFilters } from "./library-doodles";
import Top from "./Navbar/Top";
import { TopBarTitleProvider } from "./TopBarTitle";
import { WebRecorderHost } from "./web-recorder-host";

export default function DashboardInner({
	children,
	notice,
}: {
	children: React.ReactNode;
	notice?: React.ReactNode;
}) {
	return (
		<TopBarTitleProvider>
			<div className="flex overflow-hidden flex-col flex-1 w-full min-w-0 md:my-2 md:mr-2 md:rounded-2xl dashboard-sheet">
				<LibraryDoodleFilters />
				<Top />
				{/* The root layout already provides the page's <main>. */}
				{/* biome-ignore lint/correctness/useUniqueElementIds: the skip link in the dashboard layout targets this id, and the page renders it once. */}
				<div
					id="dashboard-main"
					tabIndex={-1}
					className="flex relative flex-col flex-1 h-full min-h-0 outline-none"
				>
					<div className="flex overflow-y-auto overscroll-y-contain relative flex-col flex-1 p-5 h-full lg:px-8 lg:pt-4 lg:pb-24">
						<div className="flex flex-col flex-1 gap-4 min-h-fit">
							{notice}
							{children}
						</div>
					</div>
				</div>
			</div>
			<WebRecorderHost />
		</TopBarTitleProvider>
	);
}
