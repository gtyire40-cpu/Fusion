//! Protocol Buffers and message types shared by Fusion components.

pub mod v1 {
    tonic::include_proto!("fusion.v1");
}

#[cfg(test)]
mod tests {
    use prost::Message;

    use super::v1::{JobLimits, JobRequirements, JobSubmit};

    #[test]
    fn requirements_survive_encoding() {
        let submit = JobSubmit {
            job_id: "j".to_owned(),
            job_type: "echo".to_owned(),
            limits: Some(JobLimits {
                cpu_millicores: Some(500),
                ..JobLimits::default()
            }),
            requirements: Some(JobRequirements {
                min_logical_cpus: Some(4),
                min_available_memory_bytes: Some(4 << 30),
                architectures: vec!["x86_64".to_owned(), "aarch64".to_owned()],
            }),
            ..JobSubmit::default()
        };
        let decoded = JobSubmit::decode(submit.encode_to_vec().as_slice()).expect("decode");
        assert_eq!(decoded, submit);
    }

    #[test]
    fn messages_without_requirements_decode_as_none() {
        // What a Master from before requirements existed sends.
        let old = JobSubmit {
            job_id: "j".to_owned(),
            job_type: "echo".to_owned(),
            ..JobSubmit::default()
        };
        let decoded = JobSubmit::decode(old.encode_to_vec().as_slice()).expect("decode");
        assert_eq!(decoded.requirements, None);
    }
}
