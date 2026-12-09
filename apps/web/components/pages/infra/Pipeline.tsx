import { ANCHORS, CAP_PIPELINE, LINKS, sourceUrl } from "./content";
import { Actions, Section, SectionHeading } from "./shared";
import { MONO, TEXT_LINK } from "./theme";

export const Pipeline = () => (
	<Section id={ANCHORS.pipeline} className="pt-24 lg:pt-32">
		<div className="grid gap-x-16 gap-y-10 lg:grid-cols-[minmax(0,340px)_minmax(0,1fr)] lg:grid-rows-[auto_1fr] lg:gap-y-8">
			<SectionHeading title="The pipeline Cap runs on.">
				<p>
					Your videos go through the same media servers, speech model and CDN as
					Cap's own recordings. Cap is open source, so you can read the code.
				</p>
			</SectionHeading>
			<dl className="m-0 min-w-0 border-t border-[rgba(222,230,246,0.08)] lg:col-start-2 lg:row-span-2 lg:row-start-1">
				{CAP_PIPELINE.map((part) => (
					<div
						key={part.name}
						className="grid gap-x-8 gap-y-2 border-b border-[rgba(222,230,246,0.08)] py-5 sm:grid-cols-[120px_minmax(0,1fr)]"
					>
						<dt className="text-[14px] font-medium tracking-[-0.01em] text-[#E8ECF4]">
							{part.name}
						</dt>
						<dd className="m-0 min-w-0">
							<p className="m-0 text-pretty text-[14px] leading-[1.55] text-[rgba(232,236,244,0.56)]">
								{part.detail}
							</p>
							{part.path ? (
								<a
									href={sourceUrl(part.path)}
									className={`${MONO} ${TEXT_LINK} mt-2.5 inline-block break-all text-[11.5px] leading-[1.6] text-[rgba(232,236,244,0.42)] hover:text-[#E8ECF4]`}
								>
									{part.path}
								</a>
							) : null}
						</dd>
					</div>
				))}
			</dl>
			<Actions
				className="self-start lg:col-start-1 lg:row-start-2"
				secondary={{ label: "Read the source", href: LINKS.github }}
			/>
		</div>
	</Section>
);
