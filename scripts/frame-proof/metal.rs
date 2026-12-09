#[cfg(test)]
mod metal_probe {
    use super::*;
    use cap_project::XY;
    async fn red_frame(
        constants: &RenderVideoConstants,
        layers: &mut RendererLayers,
        frame: cap_rendering::DecodedFrame,
    ) -> Vec<u8> {
        use cap_rendering::{
            DecodedSegmentFrames, FrameRenderer, ProjectUniforms, ZoomTransformTimeline,
        };
        let config = Arc::new(ProjectConfiguration::default());
        let cursor_events = CursorEvents::default();
        let mut zoom = ZoomTransformTimeline::new(
            &[],
            None,
            &cursor_events,
            config.screen_movement_spring,
            0.0,
            None,
        );
        zoom.ensure_precomputed_until(1.0 / 30.0);
        let (base_w, base_h) = ProjectUniforms::get_base_size(&constants.options, &config);
        let sizes = constants.options.screen_size;
        let frames = DecodedSegmentFrames {
            screen_size: sizes,
            screen_frame: Some(frame),
            camera_frame: None,
            segment_time: 0.0,
            recording_time: 0.0,
            segment_has_camera: false,
            display_placeholder: false,
        };
        let uniforms = ProjectUniforms::new(
            constants,
            &config,
            0,
            30,
            XY::new(base_w, base_h),
            &cursor_events,
            &frames,
            0.0,
            &zoom,
        );
        let mut renderer = FrameRenderer::new(constants);
        let rendered = renderer
            .render_immediate(frames, uniforms, &cursor_events, true, layers)
            .await
            .unwrap();
        let center =
            (rendered.height / 2 * rendered.padded_bytes_per_row + rendered.width / 2 * 4) as usize;
        println!(
            "rendered {}x{} center {:?}",
            rendered.width,
            rendered.height,
            &rendered.data[center..center + 4]
        );
        rendered.data.as_ref().clone()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn rerender_frame_after_recovery() {
        let recording = crate::completed_audio::tests::metadata();
        let studio = recording.studio_meta().unwrap().clone();
        let options = cap_rendering::RenderOptions {
            screen_size: XY::new(160, 120),
            camera_size: None,
            preserve_screen_alpha: false,
        };
        let first = Arc::new(
            RenderVideoConstants::new_with_options(options, recording, studio)
                .await
                .unwrap(),
        );
        println!("backend={:?}", first._adapter.get_info().backend);
        assert_eq!(format!("{:?}", first._adapter.get_info().backend), "Metal");
        let project = ProjectConfiguration::default();
        let decoder = cap_rendering::decoder::spawn_decoder(
            "display",
            std::env::current_dir().unwrap().join("frame.mp4"),
            30,
            0.0,
            false,
        )
        .await
        .unwrap();
        println!("decoder = {:?}", decoder.decoder_type());
        let frame = decoder.get_frame_initial(0.0).await.unwrap();
        println!("frame format = {:?}", frame.format());
        assert_eq!(format!("{:?}", frame.format()), "Nv12");
        let mut layers = start_renderer_layers_creation(&first, &project)
            .await
            .unwrap();
        let pixels1 = red_frame(&first, &mut layers, frame.clone()).await;
        drop(layers);
        first.device.destroy();
        let failure = start_renderer_layers_creation(&first, &project);
        let (fresh, ready) = finish_editor_layers(first.clone(), failure, &project)
            .await
            .unwrap();
        assert!(!Arc::ptr_eq(&first, &fresh), "replacement device required");
        let mut layers = ready.await.unwrap();
        println!("recovered. Rendering same frame");
        let pixels2 = red_frame(&fresh, &mut layers, frame).await;
        assert!(pixels1 == pixels2);
        println!("pixel equality, {} bytes", pixels1.len());
        drop(decoder);
    }
}
