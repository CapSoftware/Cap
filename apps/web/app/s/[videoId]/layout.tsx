import type { PropsWithChildren } from "react";
import { MotionFeatures } from "./_components/MotionFeatures";

export default function ShareVideoLayout({ children }: PropsWithChildren) {
	return <MotionFeatures>{children}</MotionFeatures>;
}
